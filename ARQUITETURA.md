# Flame Engine — arquitetura do renderizador web

> **Status:** proposta arquitetural com protótipo inicial de fatia vertical em
> `engine/` (S0 parcial: cgroup/OOM de subárvore na plataforma, zygote com
> sandbox, protocolo de cápsula selada/apresentador e pipeline HTML→DOM→CSS→
> layout→pintura→cápsula). Nenhum gate S0–S8 foi declarado fechado e nenhum
> navegador com rede/JS/mídia existe ainda. Orçamentos são metas de projeto a
> validar com medições; o que já foi medido no FlameBrowser atual está marcado
> como baseline.

## 1. Resumo executivo

Este documento propõe a arquitetura do **Flame Engine**, um renderizador web
novo para o FlameBrowser com foco em memória mínima no alvo de 2 GiB (Pentium
E5300, 2 núcleos sem SSE4.1, GMA4, 1024×768, renderização por software). O
processo foi conduzido como um conselho adversarial com cinco candidatas; as
quatro primeiras foram rejeitadas e a quinta foi **aprovada com condições**.

A arquitetura final é o **Flame 2G**: um perfil oficialmente reduzido que
promete HTML/CSS/DOM/JS modernos, SPAs, formulários, Canvas 2D, SVG básico e
mídia H.264/AAC e VP8/VP9 até 480p30 garantido (720p best-effort), com envelope
de 3 abas vivas de topo, até 6 processos OOPIF no total e 1 aba visível por vez,
sem EME/DRM nem WebGL/WebGPU acelerados na v1. O perfil Flame 8G+ reutiliza a
mesma arquitetura com envelope maior e é roadmap, não entrega. O aceite formal
desse nicho pelo patrocinador é condição de validade da aprovação.

A mesma base foi pensada para **escalar dos dois lados**: roda em hardware muito
limitado e em resoluções baixas (por exemplo, 800×600, 1024×768 ou menores) se
precisar, com renderização por software como caminho de primeira classe, e em
máquinas mais potentes habilita, por perfil e capacidade detectada em runtime,
aceleração por hardware, resoluções maiores, envelope maior e recursos hoje
fora do 2G (WebGL/WebGPU, EME/DRM, codecs extras). O piso e o teto são o mesmo
engine, não dois produtos separados; os recursos de hardware forte ficam no
roadmap do Flame 8G+ e passam por gates próprios.

O desenho combina:

- **Cgroup v2 obrigatório, sem fallback de runtime**, com uma **subárvore
  `tab-<id>` por aba** (`memory.max` próprio, `memory.oom.group=1`), de modo que
  o OOM de uma aba mate topo e OOPIFs daquela aba — nunca irmãs nem o
  controlador. `memory.swap.max=0` para conteúdo; `memory.high` não notifica, e
  a evicção é preventiva via PSI/amostragem. Buffers de rede e X/XShm/zygote
  entram na contabilidade e em reservas medidas; se S0 não fechar essa conta, a
  aprovação caduca.
- **Cinco papéis**: controlador de política (autoridade de origem, cookies,
  input, orçamento, chrome de segurança mínimo), serviço de rede sandboxed com
  trabalhadores por site, apresentador sandboxed com X11/XShm, chrome de
  segurança confiável com ativos locais e processos de conteúdo por aba + OOPIFs
  (nunca compartilhados entre abas, origens opacas isoladas, chave PSL + porta
  não padrão).
- **Composição por origem e cápsulas seladas de uso único** em `memfd`, com
  posse única, validação de IDs/geometria, cópia imutável no apresentador,
  transformações hierárquicas validadas pelo controlador, rate-limit de dano e
  proibição de cópia sem selo. Se o custo das cápsulas estourar S2, abandona-se
  o protocolo em vez de afrouxar a segurança.
- **Zygote limpo com fork + COW** e nenhum pool reutilizado entre origens;
  descartar é matar a subárvore cgroup e devolver páginas ao SO.
- **Ciclo de vida explícito**: aba oculta congela timers/rAF e libera estado
  local; o descarte usa checkpoint anterior à evicção (DOM, campos,
  contenteditable, seleção, scroll, Canvas limitado, posição de mídia), sem
  prometer heap JavaScript. Abas protegidas são prioridade, não garantia; não há
  diálogo durante OOM.
- **Baixo consumo como invariante em qualquer hardware**: RAM, GPU e CPU baixos
  são obrigação em todos os perfis; hardware potente só compra mais abas,
  resolução e recursos dentro de orçamentos declarados. Meta de produto: **≤50 MB
  por página de YouTube em regime estável, ou menos**, medida por aba/subárvore
  cgroup e validada em S4/S8; aceleração por hardware não pode inflar memória
  total (VRAM/GEM contabilizados) e CPU/GPU só trabalham com dano.
- **Gates S0–S8 com critérios objetivos de abandono**, começando por cgroup/OOM,
  zygote/COW e contrato de composição antes do engine; depois engine e primeira
  página real (Wikipédia estática), Wikipédia com CSS/JS, GitHub, Gmail/Docs e
  YouTube. WPT por fase tem metas numéricas; Gmail/Docs/YouTube só são
  anunciados após seus gates.

O conselho rejeitou A (monólito de dois processos), B (federação por site com
broker no TCB), C (células de aba com concessões cooperativas) e D (processos-
caixa com OOM por folha, fallback memory cage e escopo incoerente). A quinta
candidata foi aprovada porque trocou promessa por contrato: escopo público
reduzido, limite imposto pelo kernel, OOM por subárvore, TCB explicitada e
gates mensuráveis. Ainda assim, a aprovação depende do aceite formal do nicho e
do fechamento da contabilidade em S0. Todos os orçamentos deste documento são
**metas a validar com medições**, não medições; o que foi medido no FlameBrowser
atual está marcado como baseline.

## 2. Ponto de partida, alvo e escopo

O FlameBrowser atual é um shell em C/GTK3 com chrome desenhada à mão em
Cairo/Pango e conteúdo entregue pelo WebKitGTK 4.1. A chrome já é barata: a
nova aba nativa custa cerca de 27 MB e não cria `WebKitWebView`. O custo que
domina o navegador com páginas abertas é o motor de conteúdo.

| Baseline medida no FlameBrowser atual | FlameBrowser | Brave (referência) |
|---|---:|---:|
| Nova aba nativa | 27 MB (1 processo) | 323 MB (10 processos) |
| 1 aba na Wikipédia | 428 MB | 312 MB |
| 3 abas recém-abertas (Wikipédia + GitHub + g1) | 914 MB | 544 MB |
| `WebKitWebProcess` no GitHub | 220–460 MB (RSS) | — |

Valores de memória do FlameBrowser/Brave são PSS somado de todos os processos,
medianas de três rodadas em display virtual sem GPU (README, dez/2026). A meta
não é "ganhar do Brave por pouco": é mudar a curva para que o piso e o custo
marginal por aba caibam com folga nos 2 GiB do alvo.

**Máquina-alvo mínima:** Pentium Dual-Core E5300 (2 núcleos, x86-64 sem SSE4.1),
2 GiB de RAM, Intel GMA 4 Series, 1024×768, renderização por software. Esse é o
**piso** que a arquitetura precisa atender, não o único hardware suportado: o
mesmo engine dimensiona layout, tiles e backing store pelo viewport real (então
funciona em resoluções baixas, se necessário) e, em máquinas mais potentes,
habilita por perfil e detecção de capacidade aceleração por hardware, resolução
maior, envelope maior e recursos hoje fora do 2G — como roadmap, sem virar outro
produto. O E5300 já mostrou que JITs que emitem SSE4.1 sem verificar a CPU
derrubam o processo; o binário base e a VM precisam respeitar a linha de base de
ISA, com otimizações para CPUs melhores selecionadas em runtime.

**O que "do zero" significa aqui:** o núcleo do renderizador — modelo de
documento, estilo, layout, pintura, composição, ciclo de vida e isolamento — é
novo. Componentes de plataforma que não são a vantagem competitiva do projeto
podem ser reutilizados atrás de fronteiras explícitas: VM JavaScript, TLS e
HTTP no serviço de rede sandboxed, decodificadores de imagem/fonte e codecs de
mídia. Escrever TLS ou um codec de vídeo do zero só adicionaria superfície de
ataque e custo de manutenção.

**O que "compatibilidade" significa depois do conselho:** o objetivo original
era compatibilidade ampla e crescente com a web moderna — HTML/CSS atuais, DOM e
eventos, SPAs com JavaScript, formulários, mídia — sem um subconjunto "toy", e
não paridade instantânea com Blink/Gecko/WebKit. O conselho concluiu, porém, que
em 2 GiB essa promessa não é crível na v1: o perfil **Flame 2G** declara
publicamente o escopo reduzido (seção 9.1) e o perfil **Flame 8G+** fica como
roadmap para a ambição maior. Compatibilidade continua sendo um caminho medido
com WPT e sites reais, com degradação explícita, agora dentro de uma matriz de
suporte pública.

## 3. Critérios e método do conselho

Toda candidata foi avaliada nos mesmos oito critérios:

1. **Memória** — piso em repouso/nova aba, custo por aba e por origem, picos,
   fragmentação.
2. **Compatibilidade** — HTML/CSS/DOM/JS/SPAs/mídia; caminho realista para a
   web real, sem subconjunto-toy.
3. **Segurança** — conteúdo hostil, SOP, isolamento de site, sandbox, TCB.
4. **Robustez** — crash, hang, OOM; o que morre e como recupera.
5. **Desempenho no E5300/software** — startup, input, scroll, layout,
   rasterização, uso dos dois núcleos.
6. **Incrementalidade e complexidade** — mutações DOM, invalidação de
   estilo/layout, custo de construir e depurar.
7. **Ciclo de vida e despejo** — abas ocultas, pressão de memória, snapshots,
   formulários e JavaScript vivo.
8. **Observabilidade** — contabilização por aba/origem e como impor orçamento.

O processo foi adversarial e sequencial. Para cada candidata, um subagente
**otimista** defendeu o melhor caso possível e um **pessimista** procurou modos
de falha concretos. Um subagente **juiz** independente, sem lealdade aos dois,
decidiu entre aprovar ou rejeitar. Uma rejeição gera objeções vinculantes que a
candidata seguinte precisa resolver. O registro de cada rodada está nas seções
seguintes.

## 4. Rodada 1 — Candidata A: monólito compacto de dois processos

**Proposta.** Um processo broker/UI (janela, chrome, rede/TLS, cookies,
storage, políticas, composição e rasterização software) e **um único processo
engine** com todas as abas e todos os frames de todas as origens. Cada
documento vive em arenas compactas com handles de 32 bits: DOM, estilo e layout
sem ponteiros; strings internas; caches globais de fontes, imagens
decodificadas, estilos e bytecode; display lists compactas por viewport;
tiles esparsos. Aba oculta congela timers e tenta serializar um snapshot
lógico, isentando formulários sujos, mídia e JavaScript vivo. Núcleo em Rust,
com `unsafe` confinado à VM JavaScript e aos decodificadores.

**Caso otimista.** A candidata ataca a duplicação estrutural entre abas e
processos: o que é compartilhável (fontes, imagens, estilos, bytecode) vira
cache global e o que é específico vira documento compacto. Script, DOM,
estilo e layout no mesmo espaço de endereço eliminam IPC por mutação e deixam
o broker rasterizar enquanto o engine calcula o próximo layout — boa divisão
para dois núcleos. Também é bem mais construível que um motor multi-processo
desde o primeiro dia. O otimista condicionou a aprovação a Rust + capacidades
por origem + sandbox, snapshot confiável como checkpoint, GC/arenas/caches com
limites rigorosos e compatibilidade real dependente de VM e decodificadores.

**Caso pessimista.** Sem isolamento entre origens no mesmo espaço de endereço,
um bug na VM, num decoder ou uma confusão de handles transforma qualquer aba
em acesso aos dados das vizinhas; Rust reduz o risco no núcleo, mas o `unsafe`
está justamente em quem processa bytes hostis. O processo único é a unidade de
crash, hang e OOM: uma aba derruba todas e não se mata uma thread com
segurança. Snapshot lógico de SPAs é uma ficção — closures, listeners,
promises, workers, canvas e observers não cabem em DOM+estilo+layout — e as
isenções excluem exatamente as abas mais pesadas. Caches compartilhados não
encolhem heaps JavaScript, imagens decodificadas, vídeo ou layout de cada
documento; arenas fragmentam sob mutação; páginas gigantes continuam
inteiras; e memória por aba/origem é difícil de contabilizar e impor dentro de
um único processo.

**Veredito do juiz — rejeitada.** A tese de memória é plausível, mas os
critérios 3, 4, 7 e 8 falham estruturalmente. O isolamento de site não
sobrevive a todas as origens no mesmo espaço de endereço; o processo único é
unidade de crash, hang e OOM; snapshot lógico não substitui heap JavaScript
vivo; e o broker não consegue impor orçamento por aba sobre um heap opaco sem
confiar no engine. O juiz classificou como administráveis a fragmentação de
arenas, a partição de caches, o custo de IPC e a otimização para o E5300.

Objeções vinculantes: (1) ausência de isolamento físico entre origens, com VM
e decodificadores no mesmo TCB de conteúdo; (2) processo único como unidade de
falha; (3) despejo dependente de snapshot lógico; (4) orçamento por aba não
imponível; (5) ganho de memória não demonstrado no hardware-alvo nem nos sites
pesados.

Requisitos impostos à próxima candidata: (1) fronteira de processo por site
para conteúdo não confiável, com broker fora do TCB de conteúdo e sandbox por
processo; (2) unidades termináveis — crash, hang ou OOM de uma origem não
derruba UI nem outras abas; (3) despejo verificável sem serializar heap
JavaScript, com abas pesadas congeladas, descartadas ou recarregáveis sob
pressão; (4) compartilhamento de recursos imutáveis por serviço confiável, com
caches limitados e particionados por origem; (5) contabilidade externa e
limites por unidade, convertendo pressão em despejo antes do OOM; (6) protótipo
medido no E5300 com Wikipédia, GitHub, Gmail/Docs e YouTube, reportando pico,
piso, custo de IPC e latência.

## 5. Rodada 2 — Candidata B: federação de processos por site

**Proposta.** O juiz da rodada anterior exigiu fronteira de processo por site;
esta candidata a torna o eixo central. O broker/UI continua com janela, chrome,
rede/TLS, cookies/storage, políticas, orçamento, composição e rasterização
software — sem processo de GPU nem utilitários persistentes. Cada **site
instance** (esquema + domínio registrável) ganha um processo renderer,
compartilhado pelas abas e frames do mesmo site; frames cross-site vão para
outro processo (OOPIF). Renderers são sandboxed, sem rede nem filesystem, e
saem de um pool reutilizável.

Dentro do renderer, o núcleo compacto da candidata A é mantido para o que é
local ao site: arenas com handles de 32 bits, DOM/estilo/layout compactos,
heaps JavaScript separados por realm, display lists por viewport. O broker
rasteriza em tiles esparsos e compõe; caches imutáveis de fontes, imagens,
estilos e bytecode ficam no broker, particionados por origem/credenciais. Cada
renderer recebe um orçamento (por exemplo, teto flexível de 256–320 MB, com
limite rígido via `rlimit`/cgroup). Sob pressão, descarta caches, congela abas
ocultas e, se preciso, descarta o processo inteiro depois de salvar URL,
histórico e campos de formulário; ao voltar, a aba recarrega. Não há promessa
de snapshot de heap JavaScript. Crash, hang ou OOM de um renderer mata apenas
aquele site; o broker recarrega as abas afetadas.

**Caso otimista.** B inverte onde a memória é gasta: estado caro,
compartilhável e confiável (rede, cookies, caches imutáveis) no broker; estado
grande, mutável e hostil (DOM, estilo, layout, heap JavaScript) em processos
descartáveis por site. O display list é tratado como entrada hostil validada;
VM e decodificadores ficam dentro do sandbox. A unidade de falha é o site, não
o navegador, e o descarte não exige snapshot de heap. O otimista reconhece os
custos: abas irmãs do mesmo site caem juntas, iframes cross-site podem
multiplicar processos, caches globais exigem particionamento e a rasterização
no broker disputa os dois núcleos com os renderers. Sua aprovação é
condicionada a gates medidos de piso, CPU/IPC, compatibilidade e isolamento,
com critérios claros de abandono.

**Caso pessimista.** O piso por processo (runtime, alocador, VM, fontes/ICU,
decodificadores) somado ao fan-out de iframes cross-site pode consumir
centenas de MB antes dos heaps; em 2 GiB, o orçamento acabaria no terceiro
site. A soma dos caps por processo não é um orçamento global: amostragem lenta
não impede um loop de alocação de atingir o OOM do kernel, e `RLIMIT_AS`
quebra VMs que reservam espaço virtual enquanto `RLIMIT_DATA` não conta mmap.
Pior: rasterizar display lists e decodificar bytes hostis dentro do broker o
devolve ao TCB de conteúdo; uma lista patológica bloqueia a única thread de
rasterização e congela todas as abas. A unidade de término é o site, não a
aba: Gmail + Docs no mesmo processo caem juntos. O isolamento por domínio
registrável não cobre `*.github.io`, S3, origens opacas e portas; a mídia
multiplica buffers e tráfego de quadros; e o pool reutilizado carrega
high-water mark e fragmentação. O pessimista conclui que B, como especificada,
deve ser rejeitada: é preciso tirar raster/decoder do broker, trocar caps por
contabilidade global síncrona e definir terminabilidade por aba.

**Veredito do juiz — rejeitada.** O juiz reconheceu avanços reais (processos
por site, despejo sem heap, caches particionados), mas considerou centrais
quatro falhas. O broker rasterizava display lists e decodificava imagens hostis
no processo confiável e ainda tinha uma única thread que podia ser bloqueada
por uma lista patológica. Os tetos por processo somavam mais que a RAM e não
formavam orçamento global; amostragem lenta não impediria um loop de alocação
de chegar ao OOM killer. A unidade de término era o site, não a aba: Gmail e
Docs no mesmo processo caíam juntos. O isolamento por domínio registrável
ficava irregular (`*.github.io`, S3, origens opacas, portas) enquanto iframes
cross-site multiplicavam o piso. O caminho de mídia não estava especificado, e
o pool reutilizado podia conservar high-water mark sem reset verificável.

Objeções vinculantes: (1) broker no TCB de conteúdo; (2) limites sem orçamento
global síncrono; (3) terminabilidade por site, não por aba; (4) regras de
origem/site e fan-out de iframes sem política fechada; (5) mídia sem caminho de
memória compartilhada e orçamento; (6) ciclo de vida sem reset real nem
proteção de estado editável; (7) ganho não medido no E5300.

Requisitos impostos à próxima candidata: (1) tirar rasterização e decodificação
do broker, com serviços sandboxed, protocolo estreito e nenhuma operação hostil
capaz de bloquear a UI; (2) contabilidade síncrona global por alocador,
reservas e despejo antes do limite, broker protegido do OOM killer e fallback
sem cgroup v2; (3) terminabilidade por aba, inclusive no mesmo site, com
orçamento individual e recuperação sem derrubar irmãs; (4) regras fixas de
origem/site, origens opacas tratadas e fan-out de iframes limitado por
adiamento e congelamento explícitos; (5) mídia com memória compartilhada e
orçamento próprio, medida em 720p no E5300; (6) reset real de memória
(`madvise`/descarte), piso e custo de recriação medidos, sem perder edição sob
pressão; (7) protótipo medido no alvo com critérios objetivos de abandono.

## 6. Rodada 3 — Candidata C: células de aba com pipeline de pixels

**Proposta.** A candidata C parte das objeções do juiz da rodada B e move
para dentro do sandbox tudo o que processa dados hostis. O broker/UI continua
confiável e pequeno: janela/chrome, rede/TLS, cookies/storage, políticas,
supervisor de processos, **Memory Broker** e compositor. Ele não interpreta
HTML/CSS/JS, não recebe display lists, não decodifica imagens, fontes ou mídia
e não rasteriza caminhos ou filtros. Do conteúdo só recebe buffers de
pixels/tiles em memória compartilhada e descritores fixos e validados
(retângulo, clip inteiro, opacidade, z-order, deslocamento). Se um renderer
trava, a UI e as outras abas continuam respondendo.

A unidade de isolamento, término e orçamento passa a ser o **processo de aba**
— uma aba de topo, um processo, nunca compartilhado entre abas, mesmo no mesmo
site. Frames cross-site rodam em processos-filho de site (OOPIF) vinculados
àquela aba, sem compartilhamento entre abas; origens opacas são sempre
isoladas. A chave de site é esquema + domínio registrável pela Public Suffix
List (porta não padrão entra na chave), com opção de isolamento origin-keyed
para documentos que o pedem. Processos nascem de um **zygote limpo**, sem
estado de site, por `fork` + copy-on-write; código do engine, VM, bibliotecas
de texto e builtins são páginas read-only compartilhadas. Renderers não
carregam GTK/GLib/Cairo/Pango. Não há pool que reutiliza processo com estado de
site: cada aba/frame nasce de um fork novo e, ao ser descartado, o processo
morre e as páginas voltam ao SO. A meta de piso privado é 8–12 MB por processo
de aba em página leve, com iframes menores e um zygote limpo de reserva.

O renderer tem um engine single-threaded no main e, no máximo, uma thread de
rasterização enquanto a aba está visível. O núcleo é compacto: arenas e
handles de 32 bits, style groups internados, layout efêmero, display list
local, strings internas e VM JavaScript atrás de um adaptador com alocador
instrumentado. Imagens e mídia são decodificadas dentro do próprio sandbox do
renderer. Ele rasteriza tiles esparsos (por exemplo, 64×64) em memória
compartilhada e envia ao broker os handles dos tiles prontos e as regiões de
dano; o broker compõe e apresenta via XShm. Scroll sem handler JavaScript é
traduzido no compositor, que pede ao renderer os tiles da área exposta.
Processos de iframe entregam tiles e descritores ao broker; a composição
respeita clip, opacidade e deslocamento simples.

O orçamento é global e síncrono. O Memory Broker concede ao renderer
**concessões de memória** (pools `memfd`) em blocos; o total concedido nunca
excede o orçamento global. Alocações de arena, VM (via allocator hooks e GC),
decodificadores, tiles e shm contam contra a cota da aba; a cota é um
empréstimo do pool global, não a soma de máximos independentes. Ao esgotar o
pool local, o renderer pede mais; o broker só concede se houver verba ou algo
evictável. No soft cap o renderer faz GC e descarta caches e estado efêmero;
no hard cap a negação é tratada como OOM da aba — recarrega ou descarta — e
nunca como aborto silencioso. O broker mantém uma reserva própria e
`oom_score_adj` baixo; usa `cgroup v2` com `memory.max` quando existe e, sem
cgroup, mantém as concessões, o watchdog e limites de espaço virtual
compatíveis com a VM. Pressão global (PSI) dispara despejo em camadas. O
broker não precisa confiar no relatório de memória do renderer para saber
quanto concedeu.

No ciclo de vida, aba oculta congela timers/rAF e libera tiles, display list,
layout e atlas; após um prazo ou sob pressão, o processo da aba e seus filhos
são mortos, preservando URL, histórico, scroll e um journal de campos
editáveis. Ao ativar, recarrega. Tiles e atlas existem só para a aba visível.
Abas com edição não salva, áudio ou câmera são “pinadas”: não são descartadas
em silêncio; primeiro o broker evicta todo o resto e, se ainda faltar
orçamento, mostra uma escolha ao usuário em vez de perder edição. Não há
promessa de snapshot de heap JavaScript.

Recursos imutáveis — fontes/ICU, imagens decodificadas e bytecode — ficam no
broker como páginas read-only em shm, particionados por origem/credenciais,
com orçamento e LRU; o renderer mapeia só o necessário, e deduplicação física
só acontece para recursos públicos ou autorizados. Mídia decodifica no
renderer e compõe em tiles locais; só tiles RGBA prontos chegam ao broker, sem
copiar vídeo por IPC. 720p no E5300 é um gate medido: se não couber em
CPU/quadros, há degradação explícita de resolução ou taxa de quadros, sem
estourar o orçamento. O orçamento da aba inclui os processos-filho; iframes
cross-site que não couberem ficam suspensos com um placeholder “carregar” (ou
são adiados por `loading=lazy`), nunca co-localizados à força com outra origem.
O núcleo é escrito em Rust; `unsafe` fica confinado à VM JavaScript, aos
decodificadores e ao rasterizador, todos dentro do sandbox da aba.

**Caso otimista.** C trata memória como contrato de arquitetura, não como
tuning. O broker só recebe tiles RGBA prontos e descritores fixos; rasterização,
imagens, fontes e mídia ficam no sandbox da aba, encolhendo a superfície
confiável para um validador e um compositor de pixels. Como o broker concede a
memória em pools e não depende do relato do renderer, o teto global deixa de
ser uma soma de promessas. O processo por aba dá término real — abas do mesmo
site não caem juntas, OOPIFs são filhos vinculados à aba — e descartar passa a
ser matar o processo e seus filhos, com reset real via zygote COW. O otimista
condiciona a aprovação a provar o piso de 8–12 MB, um zygote limpo sem threads
herdadas e COW que não quebre cedo, contabilidade que cubra stacks, código
privado e page tables, validação rigorosa de descritores e compatibilidade com
Gmail/Docs/YouTube 720p dentro do orçamento.

**Caso pessimista.** As concessões só limitam quem aloca por elas: libc, ICU,
VM e JIT podem chamar `mmap`/`brk` direto; `RLIMIT_AS` quebra VMs reais,
`RLIMIT_DATA` não cobre shm e page cache, e sem `cgroup v2` não há limite
duro. Páginas COW sujas, page tables, stacks, slab do kernel e buffers do
compositor ficam fora da conta, de modo que o broker pode achar que concedeu
800 MB enquanto o RSS real é muito maior. O piso de 8–12 MB só vale com a VM
não inicializada; com isolates, JIT, ICU/HarfBuzz mutáveis e stacks, 20–40 MB
por processo é mais realista, e 10–30 iframes cross-site por aba geram dezenas
de processos. O broker continua no TCB de pixels: há TOCTOU no shm, reciclagem
de buffers entre origens, descritores forjados e flood de dano saturando o
compositor; X11, XShm e o rasterizador também são TCB. Journal de campos não
salva Docs/Gmail, pinar abas faz o orçamento estourar, pedir escolha durante
OOM é frágil, e 720p30 sem SSE4.1 com VP9/AV1 é inviável; "degradação
explícita" não é compatibilidade. O pessimista conclui que C deve ser
rejeitada como especificada: faltam limites impostos pelo kernel, um modelo de
processos mais barato e um escopo de compatibilidade realista.

**Veredito do juiz — rejeitada.** C avança de verdade — tira rasterização e
decodificação do broker, dá processo próprio a cada aba, separa OOPIFs, usa
tiles em shm e transforma descarte em reset real — mas as premissas centrais
continuam sem mecanismo que as imponha.

Objeções vinculantes: (1) o orçamento não é um limite imposto pelo kernel:
concessões em `memfd` só vinculam o alocador cooperativo, enquanto malloc/libc,
ICU/HarfBuzz mutáveis, JIT/Wasm, stacks, COW sujas, page tables, XShm, buffers
do compositor e slab do kernel ficam fora da conta; sem cgroup v2 não há teto
duro; (2) piso e fan-out não fecham em 2 GiB: 8–12 MB é hipótese contra
20–40 MB realistas, e um processo por aba mais um filho por iframe cross-site
produz dezenas de processos; o placeholder evita o colapso, mas quebra captcha,
SSO e embeds e será frequente; (3) o broker continua no TCB de pixels: falta
contrato contra TOCTOU, reuso de buffer entre origens, descritores forjados,
overflow, sobreposição do chrome e flood de dano; (4) pinagem e journal de
campos não preservam SPAs como Gmail/Docs, e pedir escolha ao usuário durante
OOM não é política robusta; (5) mídia e compatibilidade continuam promessas:
720p30 sem SSE4.1, VP9/AV1, MSE/codecs/EME do YouTube e cópias até o compositor
não têm desenho nem medição.

Requisitos impostos à próxima candidata: (1) limite duro verificável — cgroup
v2 por aba/site ou mecanismo equivalente, com baseline de kernel/OS explícito
e fallback sem cgroup com prova de contenção, broker fora do conjunto
eliminável e com reserva própria; (2) envelope explícito de processos e
memória, com máximo de processos por aba, custo de iframe e regras de
compartilhamento compatíveis com isolamento — se 2 GiB só sustentam N
abas/iframes, declarar isso como limite de produto, não esconder atrás de
placeholders; (3) contrato fechado do compositor — shm selado ou cópia
imutável, posse única, sem reuso entre origens sem limpeza, validação inteira
de geometria, chrome em camada confiável, rate limit de dano, recuperação de
crash e modelo de ameaça incluindo X11/GTK/Cairo; (4) medir o caminho de mídia
e o gate de compatibilidade antes de escalar o engine, com plano concreto para
H.264/VP9/AV1, MSE/EME e 720p30 no E5300 — se não couber, reduzir publicamente
a ambição; (5) descarte não destrutivo sem diálogo sob pressão: reserva para
abas pinadas ou checkpoint durável limitado cobrindo mais que campos, com
comportamento definido quando o pinado excede o teto; (6) provar
incrementalidade com marcos mensuráveis — piso real, zygote limpo, COW,
primeira página real, Gmail/Docs e YouTube — e critérios objetivos de abandono
antes de construir todo o stack.

## 7. Rodada 4 — Candidata D: processos-caixa com orçamento kernel-first

**Proposta.** A candidata D reorganiza o navegador em três papéis, todos com
cgroup v2 próprio. Um **controlador** confiável cuida de chrome, rede/TLS,
cookies/storage, políticas, supervisão e orçamento, sem tocar pixels nem
interpretar conteúdo. Um **apresentador** sandboxed só tem X11, shm e o
compositor de pixels: compõe a camada de chrome confiável, enviada pelo
controlador e sempre no topo, e os frames selados do conteúdo. Os **processos de
conteúdo** seguem o modelo de C — um por aba de topo, mais OOPIFs por site
cross-site vinculados à aba, sem compartilhamento entre abas, origens opacas
isoladas e chave de site por PSL + porta não padrão.

O orçamento passa a ser **kernel-first**. Um cgroup-pai `flame-content`
(`memory.max` de 1,2 GiB em 2 GiB, `memory.oom.group=1`, `pids.max`, swap
desabilitado) contém folhas por processo; o controlador empresta cotas a partir
de um pool, de modo que a soma das folhas não exceda o teto, observa
`memory.events`/PSI e descongela ou descarta abas antes do `memory.max`.
Controlador e apresentador vivem em cgroups reservados (`memory.min`/`memory.low`,
`oom_score_adj` baixo), fora do cgroup-pai de conteúdo, para que o kernel não os
escolha como vítima de conteúdo. Como fallback para sistemas sem cgroup v2, D
propõe uma **memory cage**: espaço de endereço fixo montado no fork, pool
privado em `memfd`, janela de recursos e depois `seccomp` bloqueando `mmap`,
`brk`, `mremap`, `mprotect` e shm, com `RLIMIT_AS` no tamanho da caixa, sem JIT
(ou JIT em região pré-mapeada) e uma suíte de escape que prova a contenção.

O zygote permanece limpo e single-thread; cada aba/frame nasce de um fork novo,
nunca de pool reutilizado entre origens; descartar é matar o processo e a folha
cgroup. O **envelope mínimo em 2 GiB** é explicitado como limite de produto: até
3 abas vivas de topo, até 4 processos OOPIF no total e 1 aba visível por vez;
abas além disso ficam frias (URL, histórico, formulário) e recarregam ao ativar;
iframes cross-site excedentes mostram “não carregado: limite de memória” com
botão para liberar espaço, nunca co-localizados à força. Páginas leves podem ser
admitidas além do mínimo se a reserva base couber no pool; metas de piso a medir:
≤16 MB privados por processo de aba leve e ≤12 MB por frame.

O renderer continua single-threaded no main, com rasterização fatiada na mesma
thread, núcleo compacto (arenas/handles 32 bits, style groups, layout efêmero,
display list local, strings internas), VM com allocator hooks/GC e decodificação
de imagem/mídia dentro do sandbox da aba; caches imutáveis (fontes/ICU, imagens
decodificadas, bytecode) ficam no controlador, read-only e particionados por
origem/credenciais. O **contrato de apresentação** usa um ring de superfícies
de frame em `memfd` (ex.: 3 × 1024×768 RGBA ≈ 9 MB, cobrados na cota da aba): o
renderer escreve os tiles esparsos, desmapeia a escrita, sela o `memfd`
(`F_SEAL_WRITE|F_SEAL_SHRINK|F_SEAL_GROW`) e transfere a posse ao apresentador,
que mapeia read-only, compõe a partir de geometria inteira validada e devolve o
buffer depois de copiar/compor. O chrome fica em camada confiável fora da região
de conteúdo; dano é coalescido a 1 frame por vsync (15–30 fps), com fila máxima
de 2 frames por aba; crash do apresentador recria a janela e pede frame
completo; o modelo de ameaça declara que X11/XShm não é fronteira contra
clientes locais.

**Mídia e compatibilidade** ganham gate antes de escalar o engine: H.264/AAC
(MP4 progressivo e MSE) e VP8/VP9 (WebM) decodificados em sandbox, AV1 opcional
via dav1d só em resoluções baixas; frames YUV em ring de shm (ex.: 4 × 1,4 MB em
720p) cuja conversão gera tiles no frame selado, sem cópia de vídeo por IPC.
720p30 H.264 é medido no E5300; se não sustentar, o alvo público passa a 480p30
garantido e 720p best-effort. EME/DRM, WebGL/WebGPU acelerados e codecs pagos
ficam fora do v1 com mensagem explícita; YouTube entra por H.264
progressivo/MSE sem EME.

**Ciclo de vida.** Aba oculta congela timers/rAF e libera superfícies, display
list, layout e caches; após prazo ou pressão o processo e a folha cgroup morrem,
guardando URL/histórico/scroll e um checkpoint durável limitado (DOM serializado
+ campos + contenteditable + seleção + scroll, comprimido e com teto por aba;
sem disco em janela privada), sem prometer heap JavaScript. Abas com edição não
salva, áudio ou câmera podem ser **pinadas**: no máximo 2, com reserva de working
set (ex.: 96 MB cada, via `memory.low`/cotas) e a aba ativa sempre reservada; o
controlador evicta todo o resto antes de tocar em pinada. Se o conjunto pinado
exceder o teto, a política é definida antes da pressão: não se admite novo pin,
a UI mostra o consumo e, se um site pinado estourar o hard cap, o kernel mata só
aquela aba, que reabre do checkpoint com aviso. Nenhum diálogo durante OOM.

**Gates S1–S6** antecedem o stack: S1 cgroup v2 + OOM de folha + fallback memory
cage no E5300; S2 zygote limpo + fork COW medindo piso e recriação; S3 contrato
selado de apresentação com fuzzing de geometria e flood de dano; S4 mídia
720p/480p; S5 VM JS e piso de isolate; S6 primeira página real (Wikipédia) ponta
a ponta, depois GitHub, SPA, Gmail/Docs e YouTube. Critérios de abandono:
piso acima do alvo após otimização, envelope que não cabe, mídia que não atinge
o alvo público, WPT/sites reais abaixo do marco ou complexidade estourando o
orçamento de equipe.

**Caso otimista.** D trata memória como contrato de kernel e apresentação como
fronteira de segurança; em 2 GiB, previsibilidade vale mais que pico. O
cgroup-pai com folhas, `oom.group`, `pids.max` e sem swap dá limite verificável,
enquanto `memory.current` cobra anon, shm, page tables, slab e kernel, e COW é
debitado de quem suja. O fallback memory cage, com `RLIMIT_AS`, `seccomp` e
suíte de escape, prova contenção sem cooperação do renderer e opera com envelope
reduzido. O envelope 3 abas/4 OOPIF/1 visível transforma escassez em limite de
produto explícito; iframe excedente mostra estado e ação. O contrato selado com
posse única, chrome confiável, rate limit e modelo de ameaça X11 resolve as
lacunas de C; a mídia tem gate e redução pública para 480p30 garantido/720p
best-effort se necessário; EME/WebGL ficam fora do v1. O ciclo de vida tem
reserva de pin e checkpoint definido; S1–S6 são provas standalone com critérios
de abandono. O otimista condiciona a aprovação a: cgroup delegado funcionar no
Arch; fallback cage suportar VM, decodificadores e alocadores sem quebrar
bibliotecas; 720p/480p no E5300; o engine atingir Gmail/Docs/YouTube com pisos
de 16/12 MB; e aceitar que o controlador é TCB valioso, que X11 não protege de
cliente local e que checkpoints não salvam SPAs. Também nota que `F_SEAL_WRITE`
é irreversível: devolver o `memfd` exige recriar o buffer ou copiar de forma
imutável a cada frame, custo aceitável e cobrável na cota.

**Caso pessimista.** D é a candidata mais honesta, mas confunde “limite
declarado” com “requisito atendido”. O cgroup não é kernel-first como prometido:
`memory.current` não cobra tudo (page cache/shm compartilhado é cobrado do
primeiro que toca, caches do controlador ficam fora de `B_content`, XShm/X
server ficam no apresentador, zram/swap e parte do kernel ficam fora do memcg);
as folhas são por processo, não por subárvore de aba, então o estouro do pai
escolhe vítima entre descendentes — pode matar aba ativa/pinada, deixar OOPIFs
órfãos ou matar só o renderer principal; `memory.low` não impede OOM e
`memory.min` só protege se as reservas couberem; um `memfd` selado retido pelo
apresentador após a morte da aba mantém páginas vivas, potencialmente
reparentadas ao pai. Em 2 GiB, 1,2 GB de conteúdo + controlador + apresentador +
X + kernel + cache fecha no limite, sem margem para outros aplicativos.

O controlador vira o novo monólito confiável: TLS, HTTP, cookies, storage,
políticas, supervisor, orçamento e chrome no mesmo processo; cabeçalhos,
redirects, CSP, cookies e URL são conteúdo adversário, e um RCE no parser de
rede compromete cookies, orçamento e apresentação; a queda do controlador
derruba tudo, sem network service sandboxed. O fallback memory cage é um segundo
engine mal disfarçado: bloquear `mmap`, `brk`, `mremap` e `mprotect` após o
setup quebra malloc, `pthread`, `dlopen`, ICU, fontconfig, HarfBuzz, stacks
dinâmicas e VMs com JIT/Wasm; exigiria interpor allocator e auditar bibliotecas
C, exatamente a cooperação que D nega. `RLIMIT_AS` limita espaço virtual, não
páginas físicas: COW de `.data`, page tables e tmpfs continuam fora; faltam
bloqueios de `clone`/`fork`/`execve` e escrita em filesystem, e não há teto
agregado — a “prova de contenção” vira projeto de pesquisa, não gate barato.

O envelope também não fecha com a ambição: 3 abas vivas, 4 OOPIFs e 1 visível
não sustentam anúncios, captcha, SSO, 3-D Secure, pagamento e widgets
cross-site; iframe bloqueado quebra login e checkout; pisos de 16/12 MB são
otimistas contra 20–40 MB realistas e Gmail/Docs/YouTube passam de 96 MB com
facilidade; quando o pinado estoura o hard cap, o kernel mata a aba pinada e o
checkpoint de DOM não salva heap JavaScript, editor, undo, upload, WebRTC ou
sessão colaborativa, e pode reintroduzir estado inválido. O contrato de
apresentação está incompleto: `F_SEAL_WRITE` é permanente, então o ring de 3
vira buffer one-shot e exige novo `memfd`/mmap/page faults/selagem por frame
(~30×/s, dezenas de MB/s de cópia no E5300); OOPIFs não podem ser achatados pelo
renderer de topo sem violar SOP, e “retângulos e clips inteiros” não representam
z-order, transforms, opacidade, filtros, border-radius e scroll; hit-testing e
roteamento de input não têm dono (se o renderer de topo decide, um renderer
comprometido captura cliques); quem rasteriza o chrome não está resolvido; e um
apresentador com X11 pode keylogar teclas e ler clipboard. Mídia e complexidade:
480p30 ainda exige decode + conversão YUV + composição + render no E5300 sem
SSE4.1, 720p30 H.264 é incerto, VP9 pior, AV1 irreal; YouTube sem EME funciona
em parte, H.264 progressivo não é o caminho usual; rasterização single-thread no
main com JS e mídia transforma paint longo em hang sem watchdog; S1–S5 são
infraestrutura, S6 já é o engine inteiro; WPT sem meta numérica e “estouro de
orçamento de equipe” subjetivo não são gates objetivos.

O pessimista conclui que D deve ser rejeitada como arquitetura para
“compatibilidade ampla em 2 GiB”: as garantias centrais são falsas ou
incompletas e os limites declarados já admitem que o objetivo não cabe. São
administráveis os gates de delegação cgroup, sobrecarga de PSI/quota, piso
16/12, pin/checkpoint, 480p/720p e orçamento de equipe; exigem rejeitar o desenho
atual o modelo de OOM/TCB do controlador, o memory cage como fallback obrigatório
e o contrato de apresentação para OOPIF/input/chrome. Se o produto aceitar ser
“3 abas, 4 iframes, 480p, sem DRM/WebGL”, D é defensável; para o objetivo
declarado, não.

**Veredito do juiz — rejeitada.** D é a melhor candidata até agora — explicita
envelope, usa cgroup v2, separa apresentação, sela superfícies, prevê mídia e
ciclo de vida e troca promessas por gates — mas, para “ampla compatibilidade em
2 GiB”, as falhas restantes são conceituais, não ajustes de engenharia.

Objeções vinculantes: (1) o limite kernel-first não é duro nem atribuível: as
folhas são por processo, não por subárvore de aba; o estouro do `memory.max` do
pai pode matar aba ativa/pinada, deixar OOPIFs órfãos ou matar só o renderer
principal; `memory.current` não cobre page cache compartilhado, caches do
controlador, XShm/X server, zram/swap e parte do kernel; `memory.low` não impede
OOM; `memfd` selado retido pelo apresentador mantém páginas vivas após a morte
da aba; 1,2 GB não fecha com margem para o restante do sistema; (2) o fallback
memory cage não é mecanismo equivalente: bloquear `mmap/brk/mremap/mprotect`
quebra malloc, pthread, dlopen, ICU, HarfBuzz, stacks dinâmicas e VMs com
JIT/Wasm; `RLIMIT_AS` limita espaço virtual, não páginas físicas; faltam
`clone/fork/execve` e escrita em fs; (3) o TCB do controlador é grande demais:
TLS, HTTP, cookies, storage, políticas, supervisor, orçamento e chrome num só
processo; cabeçalhos, redirects, CSP e URLs são conteúdo adversário, e um RCE no
parser de rede compromete tudo; falta network service sandboxed; (4) o contrato
de apresentação está incompleto: `F_SEAL_WRITE` é permanente e o ring de três
vira buffer one-shot a custo proibitivo no E5300; OOPIFs não podem ser achatados
pelo renderer de topo sem violar SOP; o apresentador precisaria compor por
origem com z-order, transforms, opacidade, filtros, border-radius e scroll;
hit-testing e input não têm dono; chrome sem rasterizador definido; apresentador
com X11 pode keylogar/ler clipboard; (5) o envelope é incompatível com a ambição
declarada: 3 abas, 4 OOPIFs e 1 visível quebram SSO, captcha, 3-D Secure,
pagamentos e widgets; 2 pinadas não cobrem áudio + câmera + edição; checkpoint
de DOM não salva heap JS de SPA, editor, undo, upload ou sessão colaborativa;
480p sem EME/WebGL/codecs pagos não é “compatibilidade ampla”; (6) robustez e
gates insuficientes: rasterização single-thread no main com JS/mídia vira hang
sem watchdog ou preempção; WPT sem meta numérica e “estouro de orçamento de
equipe” não são critérios objetivos de abandono; S6 já pressupõe o engine
inteiro.

Requisitos impostos à próxima candidata: (1) modelo de OOM por subárvore/aba com
vítima determinística e contabilidade fechada de shm/memfd, page cache, caches
do controlador e X — ou declarar cgroup v2 obrigatório, sem fallback; (2)
fallback real baseado em isolamento de processo com teto físico verificável, não
em seccomp sobre o alocador C — ou retirar a promessa de fallback e declarar o
requisito de cgroup; (3) network service sandboxed separado do controlador e
TCB mínima, com rasterizador de chrome confiável dedicado; (4) contrato de
composição refeito: superfícies por origem sem achatamento, solução para
`F_SEAL_WRITE`, hit-testing com autoridade definida, transforms/opacidade/
z-order/scroll e política de input/clipboard; (5) envelope revisado com dados:
ou elevar a memória-alvo, ou declarar oficialmente o produto reduzido (“3 abas,
480p, sem DRM/WebGL/iframes pesados”) e abandonar “ampla compatibilidade”;
(6) gates com métricas: WPT com nota-alvo, latência de paint, watchdog/preempção,
recuperação de OOM e piso medido antes do engine, com S6 fatiado; (7) política
explícita de perda de estado em SPAs ou checkpoint que cubra mais que DOM.

## 8. Rodada 5 — Candidata E: perfil 2G oficial, orçamento por árvore de aba e TCB mínima

**Proposta.** A candidata E parte de uma **decisão de produto explícita**: o
alvo de 2 GiB deixa de prometer “compatibilidade ampla”. O perfil oficial
**Flame 2G** cobre HTML/CSS/DOM/JS modernos, SPAs, formulários, Canvas 2D, SVG
básico e mídia H.264/AAC e VP8/VP9 até 480p30 garantido (720p medido e
best-effort), sem EME/DRM e sem WebGL/WebGPU acelerados no v1, com envelope de
processos declarado. O perfil **Flame 8G+** usa a mesma arquitetura com envelope
maior (12 abas vivas, 16 OOPIFs, 1080p e WebGL/DRM como fases posteriores).
“Compatibilidade com tudo” passa a ser meta de roadmap do perfil maior, não
promessa do 2 GiB; há matriz de suporte pública e `about:engine` com limites e
consumo por aba.

A arquitetura tem **cinco papéis**, com TCB mínima. (1) O **controlador de
política** confiável e pequeno cuida de chrome/estado da UI, geometria
confiável, cookies/storage, políticas, supervisão, orçamento, árvore de frames e
autoridade de input; não parseia rede/TLS nem conteúdo, e não rasteriza pixels.
(2) O **serviço de rede** sandboxed faz TLS/HTTP/DNS/WebSocket, parseia bytes
hostis, não tem cookie jar/storage, recebe requisição e cookies do controlador,
devolve resposta e pode ser reiniciado. (3) O **rasterizador de chrome** dedicado
e sandboxed recebe comandos de layout confiáveis e textos/ícones (não
confiáveis) e desenha o chrome com Cairo/Pango em camada selada, sem rede,
storage ou DOM, por canal dedicado ao apresentador. (4) O **apresentador**
sandboxed tem X11/XShm, compõe camadas validadas, mantém o backing store da aba
visível e encaminha input bruto ao controlador, sem rede/storage/DOM; clipboard
só via controlador e com gesto. (5) Os **processos de conteúdo** seguem C: um
por aba de topo, mais OOPIFs por site cross-site vinculados à aba, nunca
compartilhados entre abas, origens opacas isoladas, chave de site por PSL + porta
não padrão e origin-keyed disponível.

**Cgroup v2 obrigatório, sem fallback de runtime.** A baseline é Arch moderno
com cgroup v2 delegado (systemd user slice ou helper privilegiado mínimo). Sem
cgroup v2 delegado o navegador não inicia conteúdo e mostra diagnóstico; não há
memory cage nem promessa de fallback. A hierarquia tem `flame-control.slice`
reservado (controlador + rede + chrome + apresentador; ex.: 192 MiB,
`memory.min`/`memory.low`) e `flame-content.slice` (ex.: `memory.max` = 1,0 GiB em
2 GiB, `memory.high` = 0,9 GiB, `memory.swap.max` = 0). Dentro do conteúdo há
**uma subárvore cgroup por aba** (`tab-<id>`), contendo o processo de topo e seus
OOPIFs, com `memory.max` próprio (empréstimo do pool; soma ≤ 1,0 GiB) e
`memory.oom.group=1`; processos-filho não têm `memory.max` próprio, só
`memory.high` para pressão. Assim o OOM de uma aba mata a subárvore inteira —
topo e iframes —, nunca irmãs nem o controlador; o pai de conteúdo mantém margem
de guarda e `memory.high` aciona o controlador antes. `memory.current` cobre
anon, shm/memfd, page tables, kernel e slab; caches do controlador ficam no slice
de controle; o servidor X fica fora, mas o orçamento inclui reserva fixa para
janela/XShm (2–3 buffers de viewport) e margem de OS; o conteúdo não usa
zram/swap (`swap.max=0`). Sob pressão, o controlador reduz cotas de abas frias e
mata/recarrega antes do hard cap; `about:engine` mostra memória por subárvore e
reserva.

O **zygote** é limpo, single-thread e sem estado de site, com bibliotecas e engine
read-only compartilhadas; cada aba/frame nasce de um fork novo (COW), nunca de
pool reutilizado entre origens; descartar é matar a subárvore cgroup e devolver
páginas ao SO. O **envelope mínimo garantido no Flame 2G** é: até 3 abas vivas de
topo, até 6 processos OOPIF no total e 1 aba visível por vez. Abas além disso
ficam frias (metadados, URL, histórico e checkpoint) e recarregam ao ativar;
OOPIFs excedentes mostram “não carregado: limite de memória” com ação para
liberar espaço, nunca co-localizados à força. Páginas leves podem ser admitidas
além do mínimo se as reservas base couberem no pool; metas de piso a medir antes
de escalar: ≤16 MB privados por aba leve e ≤12 MB por frame, com recálculo
público do envelope se o spike falhar.

O **renderer** é single-threaded no main com fatiamento de tarefas: arenas e
handles de 32 bits, style groups, layout efêmero, display list local e strings
internas; VM JavaScript com allocator hooks/GC e callback de interrupção; imagens
e mídia decodificadas dentro do sandbox da aba. O **watchdog** é do controlador:
ele observa heartbeat; JS roda em fatias interrompíveis via API da VM e a
rasterização é fatiada; se uma aba passar de 2 s sem heartbeat, a UI oferece
parar/recarregar sem congelar chrome (apresentador e controlador seguem vivos).
Caches do controlador guardam apenas dados imutáveis/codificados e metadados
(bytes de fontes, bytecode, regras compiladas), particionados por
origem/credenciais; imagens decodificadas são cache local da aba e morrem com
ela.

No **contrato de composição**, há camadas por origem e nenhum achatamento de
OOPIF pelo renderer de topo. O apresentador mantém backing store apenas da aba
visível (≤ viewport, ~3–6 MiB no slice de controle) e uma camada de chrome
confiável sempre no topo. Cada processo de conteúdo envia mudanças como
**cápsulas de tiles seladas e de uso único** em `memfd` (tiles 64×64 danificados
+ manifesto; tipicamente < 1 MiB, teto 4 MiB; `memfd` novo a cada envio,
`F_SEAL_WRITE|F_SEAL_SHRINK|F_SEAL_GROW` após desmapear a escrita, cobrado na
cota da aba); o apresentador valida IDs de camada/frame registrados pelo
controlador, copia de forma imutável para o backing store e fecha a cápsula. Não
há reuso de buffer entre origens; regiões do backing store são por aba e
zeradas/destruídas ao trocar; TOCTOU inexistente. O compositor faz z-order,
clip retangular/inteiro e arredondado, deslocamento/scroll inteiro e opacidade
de grupo; transformações e filtros são assados pelo processo dono dos pixels;
filtros sobre OOPIF ficam fora do v1 com degradação explícita. Dano é coalescido
a 1 frame por vsync (15–30 fps), fila máxima de 2 por aba, e flood de dano só
afeta a aba; crash do apresentador recria a janela e pede frame completo.

**Input e clipboard:** o apresentador só encaminha eventos X brutos ao
controlador. O controlador faz hit-test primeiro no chrome (geometria confiável)
e depois na árvore de frames validada; input de OOPIF vai direto ao processo do
frame. O renderer de topo não pode redirecionar clique para chrome, outra aba ou
forjar ID de frame; pode cobrir/posicionar iframes (clickjacking é risco web
conhecido, não vaza dados cross-origin). Clipboard é mediado pelo controlador
com gesto. O modelo de ameaça declara que X11/XShm não isolam de clientes X
locais, incluindo observação de teclado; o apresentador não tem rede, storage ou
cookies, e Wayland é evolução futura.

**Vida e estado.** Aba oculta congela timers/rAF e libera cápsulas, display
list, layout e cache local; após prazo ou pressão, a subárvore é morta com
checkpoint durável limitado (DOM serializado, campos, contenteditable, seleção,
scroll, snapshot Canvas 2D limitado e posição de mídia; comprimido, com teto por
aba; sem disco em janela privada). O checkpoint não captura heap JavaScript,
undo ou WebRTC; a política é explícita. Abas vivas com edição suja, áudio ou
câmera são **protegidas**: até 3 (o envelope de abas vivas), a ativa com reserva
de 128 MiB e as ocultas protegidas com `memory.low` de 64 MiB; o controlador
evicta abas não protegidas antes. Se uma aba protegida exceder o hard cap, o OOM
group mata só aquela subárvore e o controlador reabre do checkpoint avisando que
estado JS não salvo pode ter se perdido; nunca há diálogo durante OOM, e
texto/campos são recuperados do checkpoint.

**Mídia.** Gate antes de escalar o engine: decodificação H.264/AAC (MP4
progressivo + MSE) e VP8/VP9 (WebM) no sandbox; AV1 opcional em resoluções baixas
via dav1d; frames YUV em ring de shm na cota da aba (ex.: 4 × 1,4 MiB em 720p) e
conversão/rasterização local em tiles; cápsulas seladas levam só tiles RGBA.
H.264 720p30 no E5300 é medido em S4; se falhar, o alvo público do 2G é 480p30
garantido e 720p best-effort; se 480p30 também falhar, a ambição de vídeo é
reduzida publicamente de novo. YouTube entra por H.264 progressivo/MSE sem EME;
EME/Widevine, WebGL/WebGPU e codecs pagos ficam fora do v1 com mensagem
explícita; o perfil 8G+ pode adicionar depois.

**Gates mensuráveis e incrementalidade.** S0: baseline de plataforma (cgroup v2
delegado, OOM de subárvore mata só a aba, controlador/apresentador sobrevivem;
sem fallback). S1: zygote/fork COW com piso privado e custo de recriação medidos,
alvo ≤16 MB/aba e ≤12 MB/frame; se não atingir após uma rodada de otimização,
recalcular envelope ou abandonar. S2: contrato de composição com fuzzing de
geometria/IDs (zero escape) e custo de cápsulas medido (se > 10 ms/frame ou >20%
de CPU a 15 fps, trocar para cópia imutável no apresentador ou abandonar o
protocolo). S3: TCB — revisão de superfície, fuzzing de rede/chrome e teste de
crash/restart de cada serviço. S4: mídia 720p30 e 480p30 no E5300, com ajuste
público do alvo. S5: VM/engine core — piso de isolate, benchmarks JS e primeira
página estática. S6 é fatiado: S6a Wikipédia estática, S6b Wikipédia com CSS/JS,
S6c GitHub, S7 Gmail/Docs, S8 YouTube. Metas WPT numéricas por fase (ex.: parse
HTML/CSS e seletores/cascata ≥95% do subconjunto da fase 1; DOM/eventos ≥90% na
fase 2; flex/grid/animações ≥85% na fase 3; zero crash conhecido em 24 h de
fuzzing por gate). Desempenho: feedback de chrome ≤50 ms p95; frame de scroll
≤66 ms p95 (15 fps); primeira pintura local ≤2 s após HTML em página de teste.
Critérios objetivos de abandono: S0 falha → plataforma não suportada; piso fora
do alvo após uma rodada → recalcular/abortar; S2/S4/S5/S6 falham → reduzir
escopo público ou parar antes de construir o resto. O engine é construído em
fatias verticais; S6a já roda no navegador antes de S7/S8.

**Caso otimista.** E é a primeira candidata que troca promessa por contrato
verificável: o ponto decisivo não é ter mais processos, mas alinhar escopo
público, orçamento físico e critérios de abandono. O cgroup v2 obrigatório, com
uma subárvore `tab-<id>` por aba (`memory.max` próprio e `memory.oom.group=1`),
dá OOM determinístico: mata topo e OOPIFs da aba, nunca irmãs nem controlador.
`memory.current` cobre anon, shm/memfd, page tables, kernel e slab; caches do
controlador ficam no slice de controle, e X/backing store entram como reserva
fixa mais margem de OS. E elimina o fallback memory cage e declara o requisito:
sem cgroup v2 delegado não inicia conteúdo, com diagnóstico. Os cinco papéis
separam os dados hostis: o controlador não parseia rede nem pixels; o serviço de
rede, que processa bytes hostis, é sandboxed, reiniciável e sem cookie jar; o
rasterizador de chrome é dedicado; o apresentador só compõe e encaminha input
bruto; conteúdo nunca é compartilhado entre abas.

O contrato de composição fecha as lacunas de D: camadas por origem sem
achatamento de OOPIF; `F_SEAL_WRITE` resolvido por cápsula nova a cada envio,
selada após desmapear a escrita, com IDs validados pelo controlador e cópia
imutável no apresentador; sem reuso entre origens e sem TOCTOU. Hit-testing tem
autoridade definida — chrome primeiro, depois árvore de frames validada — e
input de OOPIF vai ao processo do frame, sem o topo forjar destino. Z-order,
clip, scroll, opacidade e transformações assadas pelo dono dos pixels estão
explícitos; filtros sobre OOPIF saem do v1. Clipboard só por gesto via
controlador; o modelo reconhece que X11/XShm não isolam de clientes locais, com
Wayland no roadmap.

O envelope e o escopo são honestos: o Flame 2G promete 3 abas vivas, até 6
OOPIFs, 1 visível, Canvas 2D, SVG básico, H.264/AAC e VP8/VP9 até 480p30
garantido e 720p best-effort, sem EME/DRM nem WebGL/WebGPU no v1; o Flame 8G+
preserva a arquitetura para 12 abas, 1080p e fases posteriores. Abas e OOPIFs
além do envelope são explicitamente não carregados, nunca co-localizados à
força. Os gates S0–S8 têm métricas e critérios de abandono (piso ≤16/12 MB,
cápsulas ≤10 ms/frame ou ≤20% de CPU, mídia 720p/480p, WPT por fase e
subconjunto, feedback de chrome ≤50 ms p95, scroll a 15 fps, watchdog de 2 s,
zero crash em 24 h de fuzzing). O checkpoint cobre DOM, campos, contenteditable,
seleção, scroll, Canvas limitado e posição de mídia, sem prometer heap JS, undo
ou WebRTC; abas protegidas até 3 e, se estourar o hard cap, o OOM mata a
subárvore e o controlador reabre do checkpoint avisando da perda possível de
estado JS.

Contra A/B/C/D, E mantém a decomposição de processos de C, mas resolve OOM por
subárvore e contabilidade fechada; tira o fallback frágil de D e o TCB
excessivo do controlador; contra navegadores mainstream, promete menos
compatibilidade, mas memória previsível e TCB menor no nicho 2 GiB. O otimista
condiciona a aprovação aos gates S0–S2: cgroup delegado, OOM de subárvore e
sobrevivência do controlador no Arch alvo; pisos de 16/12 MB e custo de cápsula
≤10 ms/20% CPU; VM/engine atingindo WPT e 480p30/15 fps no E5300; checkpoint e
abas protegidas aceitáveis para SPAs reais; risco residual de X11 aceito. Se os
primeiros gates falharem, o projeto morre cedo e publicamente, antes de gastar
anos. Escopo reduzido não é rendição: é a única forma de um navegador novo
sobreviver no E5300 sem repetir a promessa de “tudo em 2 GiB”.

**Caso pessimista.** E é a mais honesta até aqui, mas ainda promete garantias
que o desenho não sustenta. A aritmética não fecha: 1,0 GiB de conteúdo + 192
MiB de controle = 1.216 MiB, sobram ~832 MiB para kernel, Xorg/DDX, WM, systemd,
fontconfig, dbus, page cache e outros apps; cabe em repouso, não em pico, e o
envelope de três abas pode chegar a 1,2 GiB antes de X/OS — pior que o baseline
de 914 MiB. `memory.low` e `memory.min` protegem contra reclaim, não reservam
alocação nem impedem OOM. Sem swap no conteúdo, anon e shmem/memfd selados são
irrecuperáveis; page cache pode ser descartado, mas não garante espaço. A
contabilidade não é fechada entre slices: respostas HTTP, WebSocket, TLS e
filas do serviço de rede, embora provocados por uma aba, são cobrados no slice
de controle; XShm, X server, GPU/GEM, journald e páginas compartilhadas do
zygote idem. Um download ou WebSocket hostil pode estourar os 192 MiB sem tocar
no `memory.max` da aba. Se o OOM nasce no cgroup pai por carga não atribuída ou
rajada de page faults, o `memory.oom.group` da aba não governa: ligado no pai,
mata todas as abas; desligado, a vítima é escolhida pelo kernel. OOM global pode
matar apresentador, X ou controlador; não há `oom_score_adj` nem systemd-oomd;
`memory.high` só estrangula e não avisa nem impede atravessar o max antes da
evicção. Delegar cgroup no Arch sem root depende do user manager, e o “helper
privilegiado mínimo” vira parte da TCB e nova superfície de ataque.

A TCB também não é mínima: “o controlador não parseia rede” é incompatível com
ser autoridade de cookies, storage, SOP e origem. Redirect, `Set-Cookie`, CORS,
CSP, HSTS, IDNA/PSL e origem canônica exigem parsear metadados hostis; se isso
fica no serviço de rede, uma rede comprometida mente a origem e o controlador
aplica cookies/storage no domínio errado. O cookie jar separado não basta: o
serviço recebe cookies em claro e tem rede; um exploit nele exfiltra sessões. O
rasterizador de chrome sandboxed recebe textos/fontes não confiáveis e tem canal
direto ao apresentador: comprometido, desenha cadeado, URL ou diálogo falsos;
não é confiável. O apresentador em X11 aceita keylogging de qualquer cliente X
local e expõe X/MIT-SHM/XKB/clipboard; o clipboard mediado continua global no X.
A TCB é distribuída, não mínima.

A cápsula selada por dano resolve TOCTOU, mas custa `memfd_create`/`ftruncate`/
`mmap`/page faults/cópia/`munmap`/`seal`/fechamento por frame. Um quadro
1024×768 RGBA tem 3 MiB; a 30 fps são 90 MiB/s só de ida, 180 MiB/s com backing
store, mais rasterização software no E5300. O gate S2 pode reprovar, mas o
fallback “cópia imutável no apresentador” é inválido: copiar de buffer
compartilhado sem selo reabre TOCTOU; com selo, o custo permanece. Transformações
“assadas pelo dono dos pixels” colidem com transform/opacity/scroll de ancestral
sobre OOPIF: o dono cross-origin não conhece o transform do topo, e o
apresentador não pode aplicá-lo sem geometria confiável; pintura e hit-test
divergem. `F_SEAL_WRITE` exige ausência de qualquer alias gravável em todos os
processos/threads; validar `EBUSY` e tratar falha não está no contrato.

O envelope de 3 abas e 6 OOPIFs não cobre SSO/captcha/3DS/pagamento com vários
iframes, Gmail/Docs/YouTube; abas ocultas congeladas quebram SPAs com
timers/WebSocket, e recarregar perde estado JS. Checkpoint de DOM/canvas não
salva heap, undo, edição em andamento nem colaboração; e não se serializa DOM
sob OOM — o `oom.group` mata antes. Checkpoint periódico seria stale, caro em
CPU/I/O/memória e inexistente em privada; “campos recuperados” só valem até o
último checkpoint. Os 128/64 MiB via `memory.low` não protegem contra OOM; três
abas protegidas que crescem estouram 1 GiB e uma morre sem diálogo. O piso “≤16
MB privados/aba” mede a métrica errada: esconde COW, páginas compartilhadas,
shmem e page tables cobrados noutro cgroup; S1 pode passar com o slice de
controle estourando. O perfil 2G é honesto, mas é outro produto: sem WebGL/EME e
com três abas não é navegador utilizável para 2026; o 8G+ é promessa futura.
Isso só resolve o critério 2 se o patrocinador aceitar formalmente o nicho.

Os percentuais de WPT sobre “subconjunto escolhido” não medem
Gmail/Docs/YouTube, e S6a já é um engine HTML/CSS/DOM substancial. Cinco papéis,
cgroups, zygote, protocolo de selagem, compositor, mídia e WPT para equipe
pequena é programa multi-anos. H.264 traz patentes/licenças; 480p no E5300
precisa de medição, não promessa. O pessimista conclui que E deve ser rejeitada
como está: exigem redesenho a contabilidade/OOM não fechada (rede, X, zygote e
páginas compartilhadas escapam da cota; `memory.low` não protege; OOM global
pode matar a TCB), a separação real entre autoridade de origem e serviço de
rede, o rasterizador de chrome que não pode ser confiável para UI de segurança,
o contrato de transforms/OOPIF, o fallback inválido do S2 e a falsa proteção das
abas “protegidas”. São administráveis os gates de cgroup obrigatório (pré-
requisito S0, mas o helper amplia a TCB), custo das cápsulas (S2; se falhar,
abandonar o protocolo, não copiar sem selo), 480p/720p (S4), WPT/S6 (escopo e
prazo); a redução de produto é decisão do patrocinador, não correção técnica. Se
o objetivo original de compatibilidade ampla permanece, E troca o WebKit por um
navegador menor, porém pior que o baseline em pico e cheio de promessas frágeis.

**Veredito do juiz — aprovada como contrato, com condições.** E é aprovada como
contrato para o **Flame 2G formalmente aceito pelo patrocinador**, não como
manutenção do objetivo original de “compatibilidade ampla”. A redução pública de
escopo, o cgroup v2 obrigatório sem fallback, o OOM por subárvore e os gates com
critérios de abandono são avanços decisivos. O documento, porém, ainda
superestima “TCB mínima” e “contabilidade fechada”; as correções abaixo são
condições contratuais, não sugestões:

1. **Escopo e patrocinador.** O nicho precisa de aceite formal e público antes
   do S1: 3 abas vivas, 6 OOPIFs, 1 visível, 480p30 garantido, sem
   EME/DRM/WebGL no v1. O 8G+ é roadmap, não entrega. Gmail, Docs e YouTube não
   podem ser anunciados como compatíveis antes de S7/S8; WPT de subconjunto não
   substitui esses testes.
2. **Contabilidade e OOM fechados.** Buffers de HTTP, TLS, WebSocket, downloads
   e DNS provocados por uma aba não podem ficar livremente no slice de controle
   de 192 MiB. É preciso cobrá-los na subárvore da aba — por exemplo, workers de
   rede por site/aba com cota própria — ou aplicar limite duro e backpressure
   por aba no controlador. X/XShm, páginas compartilhadas do zygote, page cache,
   slab e kernel devem ter reserva medida e política explícita. O `memory.max`
   do pai deve ser maior que a soma dos `max` filhos mais uma guarda; caso
   contrário, um OOM do pai pode matar todas as abas. `memory.high` não
   notifica: usar PSI/amostragem e evicção preventiva. `memory.low/min` não
   reserva memória; “abas protegidas” são prioridade, não garantia. Se S0 não
   fechar essa contabilidade, a aprovação caduca.
3. **Autoridade de origem e TCB.** Se o serviço de rede é hostil, não pode
   receber cookies em claro e, ao mesmo tempo, definir a origem canônica. Ou o
   controlador parseia os metadados de segurança — `Set-Cookie`, CSP, HSTS,
   CORS, redirects, IDNA/PSL — e o serviço apenas transporta bytes, ou o serviço
   de rede entra na TCB para confidencialidade de sessão, com sandbox e
   trabalhadores por site. O texto atual mistura as duas coisas. A captura de
   cookies por um serviço comprometido deve estar no modelo de ameaça.
4. **Chrome confiável.** Um rasterizador sandboxed que recebe textos/fontes não
   confiáveis e fala direto com o apresentador não pode desenhar URL, cadeado ou
   diálogo de segurança. Chrome de segurança deve ser desenhado pelo
   controlador/apresentador ou por rasterizador confiável e mínimo, usando
   apenas ativos locais; o rasterizador sandboxed fica restrito a conteúdo não
   crítico.
5. **Composição e selagem.** Transforms, opacidade, clip e scroll de ancestral
   sobre OOPIF não podem ser “assados” pelo dono dos pixels sem a geometria do
   topo. O apresentador deve aplicar a árvore de transformação validada pelo
   controlador, ou o v1 deve proibir esses casos com degradação explícita. O
   fallback do S2 — copiar sem selo — é inválido e reabre TOCTOU; deve ser
   removido. `F_SEAL_WRITE` precisa tratar `EBUSY`, ausência de aliases
   graváveis e falha de selagem; se o custo da cápsula estourar o limite,
   abandona-se o protocolo, não se afrouxa a segurança.
6. **Estado, checkpoint e gates.** OOM não serializa DOM: o checkpoint deve
   ocorrer antes da evicção ou do hard cap, com aviso exato de que o estado
   desde o último checkpoint — heap JS, undo, edição em andamento — pode se
   perder; em privada, sem disco. Abas ocultas congeladas quebram SPAs com
   timers/WebSocket, e SSO/captcha/3DS podem exigir mais de 6 OOPIFs: isso é
   limitação declarada, não bug a esconder. S1 deve medir a subárvore cgroup
   inteira, não apenas RSS privado; S6 deve incluir páginas reais, não só WPT.

**Riscos aceitos:** keylogging e clipboard global sob X11/XShm; falha de
SSO/captcha/3DS acima do envelope; perda de estado em SPAs congeladas; 480p e
ausência de EME/WebGL; licenciamento H.264; complexidade multi-anos. Se o
patrocinador não aceitar formalmente o nicho, ou se S0 não fechar rede/X/zygote,
a aprovação não se sustenta.

## 9. Arquitetura detalhada

Esta seção consolida o desenho vencedor (candidata E) já com as correções
contratuais impostas pelo juiz. Ela é a proposta de arquitetura; o protótipo
inicial em `engine/` implementa apenas a fatia vertical descrita em 11.1.1 e
não satisfaz os gates completos.

### 9.1 Produto, perfis e escopo público

O **Flame 2G** é o perfil oficial para o alvo de 2 GiB. Ele promete HTML, CSS,
DOM e JavaScript modernos, SPAs, formulários, Canvas 2D, SVG básico e mídia
H.264/AAC e VP8/VP9 até **480p30 garantido** (720p medido e best-effort), com
envelope de **3 abas vivas de topo, 6 processos OOPIF no total e 1 aba visível
por vez**, sem EME/DRM e sem WebGL/WebGPU acelerados na v1. Esse escopo precisa
de **aceite formal e público do patrocinador antes do gate S1**; sem ele, a
aprovação do conselho não se sustenta.

O **Flame 8G+** é o roadmap que reutiliza a mesma arquitetura com envelope maior
(12 abas vivas, 16 OOPIFs, 1080p, WebGL/DRM em fases posteriores); não é entrega
do 2G. “Compatibilidade com tudo” deixa de ser promessa do perfil de 2 GiB.
Gmail, Docs e YouTube **não podem ser anunciados como compatíveis antes de S7 e
S8**. A matriz de suporte pública e o `about:engine` mostram limites, consumo
por subárvore cgroup e reservas.

Fazem parte do contrato do produto, como limitações declaradas: sites que
dependem de mais de 6 OOPIFs (SSO, captcha, 3-D Secure, pagamentos com muitos
iframes) podem não funcionar; abas ocultas congeladas quebram SPAs que dependem
de timers/WebSocket; recarregar ou descartar uma aba perde estado JavaScript não
checkpointado; e não há DRM nem WebGL acelerado na v1.

#### 9.1.1 Adaptabilidade de hardware, resolução e escala

O alvo mínimo não é o teto do produto. O mesmo Flame Engine tem um **piso
extremamente modesto** e um **caminho de crescimento** claramente separado:

- **Piso (Flame 2G, entrega v1):** Pentium E5300 ou equivalente, 2 GiB, GMA4,
  renderização 100% software, resolução de 1024×768 ou menor. O layout, o chrome
  e o backing store são **dimensionados pelo viewport real**, não por um
  framebuffer fixo: em resoluções baixas o custo cai junto, e a UI se compacta
  (por exemplo, 800×600 ou janelas menores) sem virar outro engine. Se
  necessário, o usuário pode forçar modo de baixo consumo/resolução em
  `about:engine`; o software é o backend de referência e está sempre disponível.
  A linha de base de ISA é x86-64 sem SSE4.1, e nenhum caminho de código pode
  emitir SSE4.1/AVX incondicionalmente (o `jsbench.sh` já mostrou SIGILL no
  E5300).
- **Hardware mais potente (Flame 8G+, roadmap):** a mesma arquitetura com
  envelope maior (12 abas vivas, 16 OOPIFs, 1080p/high-DPI, mais codecs) e
  **backends opcionais de aceleração por hardware** — rasterização e composição
  na GPU, decodificação de vídeo via VA-API/VDPAU/equivalente, WebGL/WebGPU e
  EME/DRM — selecionados em runtime por detecção de capacidade. Em CPUs mais
  novas, kernels otimizados podem usar SSE4.1/AVX por **dispatch em runtime**,
  mantendo o binário/base portátil sem SSE4.1.
- **Regras de não-regressão:** a aceleração por hardware é um backend
  intercambiável, não uma reescrita. O caminho CPU continua sendo o fallback
  obrigatório e a referência de correção; falha, ausência ou bloqueio de driver
  cai para software automaticamente. GPU introduz novos riscos: memória de
  VRAM/GEM, sincronização, drivers hostis e superfície de ataque maior. Por
  isso, buffers de GPU entram na contabilidade/orçamento, o serviço de GPU roda
  sandboxed sem acesso a cookies/storage e o contrato de validação de
  geometria/cápsulas continua valendo. Nenhum recurso de hardware forte é
  anunciado sem passar pelos gates S9/S10 (seção 10.3); até lá, permanece
  roadmap do 8G+, não promessa do 2G.

#### 9.1.2 Baixo consumo como invariante em qualquer hardware

Baixo consumo de RAM, GPU e CPU é **obrigação em todos os perfis e em qualquer
hardware**, não uma limitação do Flame 2G. Ter mais memória, GPU ou núcleos não
autoriza o engine a inflar o consumo por página: hardware potente compra mais
abas simultâneas, resolução e recursos, **dentro de orçamentos declarados e
contabilizados**. “Sobra memória” não é justificativa arquitetural.

Metas e métricas do invariante:

- **RAM por página.** A meta de produto é **≤50 MB por página de YouTube em
  regime estável, ou menos**, medindo o custo atribuível à aba — `memory.current`
  da subárvore cgroup mais a parcela proporcional de buffers compartilhados
  (DOM, heap JavaScript, dados decodificados, ring de vídeo, decodificadores,
  tiles/cápsulas e buffers de rede) — além do piso do navegador. Páginas leves
  ficam bem abaixo disso (referência de projeto: ≤16 MB privados por aba leve e
  ≤12 MB por frame; S1 mede a subárvore inteira). Em resoluções/recursos
  maiores, o orçamento por classe é declarado explicitamente e continua
  limitado; ele não cresce junto com a RAM da máquina. Se a página de YouTube
  não couber em 50 MB após otimização, o gate S4/S8 falha e a resposta é
  otimizar buffers/caches, reduzir resolução/codec ou reduzir escopo — nunca
  aumentar o alvo silenciosamente.
- **GPU.** Aceleração é opcional e **não pode aumentar a memória total**: VRAM e
  GEM entram na contabilidade/orçamento; texturas, framebuffers e mipmaps não
  são duplicados sem necessidade; composição é dirigida por dano; o serviço de
  GPU é mínimo e sandboxed. Se um recurso não couber no orçamento de GPU/RAM,
  ele fica desligado ou cai para software.
- **CPU.** O caminho de software é event-driven, sem polling em vazio e sem
  trabalho quando nada muda; rasterização e decodificação são fatiadas; a
  composição só roda com dano; o watchdog não vira busy-wait. Em hardware forte
  a taxa de quadros pode subir, mas só com dano e dentro de orçamento de CPU por
  quadro; ócio deve ser ócio.
- **Prova comparativa.** “A mais otimizada” é ambição declarada, não fato sem
  medição: os gates incluem benchmarks no mesmo workload, no E5300 e em uma
  máquina forte, contra o baseline do FlameBrowser/WebKit e uma referência
  externa (Brave), medindo memória PSS/cgroup por aba, CPU ociosa, tempo de
  CPU/GPU por quadro e VRAM. Nenhum ganho é anunciado sem essa medição.

O invariante é sustentado pelos mesmos mecanismos do resto da arquitetura:
tiles 64×64 e dano coalescido, uma única cópia validada por cápsula selada,
caches decodificados locais à aba e mortos com ela, ring de vídeo fixo, zigote
COW, subárvore cgroup com `memory.max` e `oom.group`, e descarte por morte de
processo. Recursos novos (GPU, DRM, WebGL/WebGPU, resoluções maiores) só entram
se passarem por seus gates de memória/CPU/GPU — não podem degradar o
invariante.

### 9.2 Papéis de processo e TCB

O navegador tem cinco papéis, com fronteiras de sandbox e uma TCB **menor que a
das candidatas anteriores, mas não trivial**. A TCB real e o modelo de ameaça
estão explicitados em 9.9.

1. **Controlador de política (confiável, pequeno).** Cuida do chrome e do estado
   da UI, geometria confiável, cookie jar e storage, políticas, supervisão,
   orçamento, árvore de frames e autoridade de input. **É o dono da autoridade
   de origem**: calcula a origem canônica a partir da URL/contexto da requisição
   e parseia os metadados de segurança (`Set-Cookie`, CSP, HSTS, CORS, redirects,
   IDNA/PSL), sem confiar em nenhuma afirmação de origem vinda do serviço de
   rede. Não rasteriza conteúdo nem recebe display lists.
2. **Serviço de rede sandboxed.** Faz TLS, HTTP, DNS e WebSocket e parseia bytes
   hostis. Para resolver a contradição apontada pelo juiz, o desenho adota
   explicitamente uma das duas opções: o serviço de rede **entra na TCB para
   confidencialidade de sessão** (termina TLS e vê o `Cookie` do site), mas é
   decomposto em **trabalhadores por site**, cada um com sandbox próprio e sem
   acesso a filesystem ou ao cookie jar global; o controlador envia ao
   trabalhador apenas os cookies ligados à origem daquela requisição. A captura
   desses cookies por um trabalhador comprometido é um risco declarado no modelo
   de ameaça (9.9). O trabalhador devolve bytes brutos e o controlador faz o
   parse dos metadados de segurança e a atribuição de origem. Os buffers de
   rede (HTTP, TLS, WebSocket, downloads, DNS) provocados por uma aba são
   cobrados na **subárvore cgroup da aba** ou limitados por backpressure duro
   na mesma subárvore.
3. **Chrome de segurança confiável e mínimo.** URL, cadeado, origem, diálogos de
   segurança e indicadores de estado são desenhados por um componente confiável
   mínimo no slice de controle, usando **apenas ativos locais** (fontes bitmap e
   ícones embutidos). Um rasterizador sandboxed opcional pode desenhar conteúdo
   não crítico (título de aba, favicon, miniatura), mas nunca tem permissão para
   desenhar ou sobrepor regiões de segurança, e seu canal não alcança o
   apresentador diretamente.
4. **Apresentador sandboxed.** Tem X11/XShm, compõe camadas validadas, mantém o
   backing store da aba visível e encaminha input bruto ao controlador. Não tem
   rede, storage, DOM, cookies nem filesystem. Clipboard só é mediado pelo
   controlador com gesto do usuário. Sob X11, keylogging e clipboard global por
   clientes X locais são riscos aceitos; Wayland é evolução futura.
5. **Processos de conteúdo.** Um processo por aba de topo, mais processos-filho
   OOPIF por site cross-site vinculados àquela aba, **nunca compartilhados entre
   abas**; origens opacas são sempre isoladas; a chave de site é esquema +
   domínio registrável pela Public Suffix List + porta não padrão, com
   origin-keyed disponível. Cada processo roda em sandbox sem rede, sem
   filesystem persistente e com capacidades mínimas.

### 9.3 Orçamento, contabilidade fechada e OOM

**Cgroup v2 é pré-requisito obrigatório, sem fallback de runtime.** A baseline é
Arch Linux moderno com cgroup v2 delegado (systemd user slice ou helper
privilegiado mínimo, que passa a fazer parte da TCB). Sem delegação funcionando,
o navegador não inicia conteúdo e mostra diagnóstico; não existe memory cage nem
promessa de fallback.

A hierarquia é:

- **`flame-control.slice`** — controlador, chrome de segurança confiável, serviço
  de rede e apresentador. Meta inicial de **160–192 MiB** com `memory.min`/
  `memory.low` (que são prioridade contra reclaim, **não reserva de memória**).
  Inclui reserva medida para X/XShm, backing store da aba visível (~3–6 MiB) e
  buffers de controle.
- **`flame-content.slice`** — conteúdo, com `memory.max` igual ao pool de
  conteúdo (meta inicial de 1,0 GiB em 2 GiB, a validar em S0), `memory.high`
  em ~0,9 GiB, `memory.swap.max = 0`. O `memory.max` do pai é **maior que a soma
  dos `memory.max` dos filhos mais uma guarda**, para que um estouro do pai não
  faça o kernel escolher vítimas entre abas.
- **`tab-<id>`** — **uma subárvore cgroup por aba**, contendo o processo de topo,
  seus OOPIFs e os trabalhadores de rede/buffers cobrados àquela aba, com
  `memory.max` próprio (empréstimo dinâmico do pool; a soma dos empréstimos não
  excede o pool menos a guarda) e `memory.oom.group=1`. Processos-filho não têm
  `memory.max` próprio, apenas `memory.high` para pressão. Um OOM de aba mata a
  subárvore inteira — topo e iframes —, nunca abas irmãs nem o controlador.
- **Reservas fora da subárvore:** X server/XShm, páginas compartilhadas do
  zygote, page cache, slab e kernel não são perfeitamente atribuíveis por aba.
  Elas têm uma **reserva medida e política explícita** no orçamento de OS/X; S0
  mede o custo real e fecha a aritmética. Se S0 não conseguir fechar a
  contabilidade de rede/X/zygote, a aprovação caduca e o produto não segue para
  S1.

`memory.high` não notifica ninguém: o controlador observa **PSI, `memory.events`
e amostragem de `memory.current`** para evicção preventiva antes do hard cap. Em
pressão, reduz cotas de abas frias, descarta caches e mata/recarrega abas não
protegidas antes de chegar ao `memory.max`. `memory.current` cobre anon,
shm/memfd, page tables, kernel e slab; COW é cobrado de quem suja. O
`about:engine` mostra memória por subárvore, reservas e empréstimos.

### 9.4 Zygote, processos e envelope

O **zygote** é limpo, single-thread, sem estado de site, com bibliotecas e engine
mapeados read-only e compartilhados por COW. Cada aba/frame nasce de um `fork`
novo; não há pool que reutiliza processo com estado de site. Descartar é matar a
subárvore cgroup e devolver as páginas ao SO.

O envelope mínimo do Flame 2G é **3 abas vivas de topo + até 6 OOPIFs no total +
1 aba visível**. Abas além disso ficam frias (metadados, URL, histórico e
checkpoint) e recarregam ao ativar. OOPIFs excedentes mostram “não carregado:
limite de memória” com ação para liberar espaço e **nunca são co-localizados à
força** com outra origem. Páginas leves podem ser admitidas além do mínimo se a
reserva base couber no pool; páginas pesadas reduzem o número efetivo de abas
vivas.

S1 mede a **subárvore cgroup inteira** (`memory.current`), não apenas RSS
privado. As metas de ≤16 MB privados por aba leve e ≤12 MB por frame são
referências de projeto, não o critério único de aceite. Se após uma rodada de
otimização o envelope não couber no pool, o envelope é recalculado e o produto
reavaliado publicamente — não se esconde a falha atrás de métricas parciais.

### 9.5 Engine de conteúdo

O renderer é **single-threaded no main thread**, com fatiamento cooperativo de
tarefas. O núcleo é compacto: arenas com handles de 32 bits, style groups,
layout efêmero, display list local e strings internas. A VM JavaScript fica
atrás de um adaptador com allocator hooks, GC e callback de interrupção; imagens
e mídia são decodificadas dentro do sandbox da aba. O núcleo é escrito em Rust,
com `unsafe` confinado à VM, aos decodificadores e ao rasterizador, todos dentro
do sandbox da aba.

O **watchdog** é do controlador: ele observa heartbeat da aba; JavaScript roda em
fatias interrompíveis via API da VM e a rasterização é fatiada. Se uma aba
passar de 2 s sem heartbeat, a UI oferece parar/recarregar sem congelar o chrome
— controlador, apresentador e abas irmãs continuam vivos.

Caches do controlador guardam apenas dados imutáveis/codificados e metadados
(bytes de fontes, bytecode, regras compiladas), particionados por
origem/credenciais. Imagens decodificadas são cache local da aba e morrem com
ela; não há cache de imagem decodificada no controlador.

### 9.6 Composição, input, chrome e selagem

Camadas são **por origem**, sem achatamento de OOPIF pelo renderer de topo. O
apresentador mantém backing store apenas da aba visível (≤ viewport, ~3–6 MiB,
cobrado no slice de controle) e uma camada de chrome confiável sempre no topo,
produzida pelo chrome de segurança mínimo com ativos locais.

Cada processo de conteúdo envia mudanças como **cápsulas de tiles seladas e de
uso único** em `memfd`: tiles de 64×64 danificados mais um manifesto (tipicamente
< 1 MiB, teto de 4 MiB). Um `memfd` novo é criado a cada envio; o renderer
escreve, desmapeia a escrita, sela com `F_SEAL_WRITE|F_SEAL_SHRINK|F_SEAL_GROW`
e transfere a posse; o apresentador valida os IDs de camada/frame registrados
pelo controlador, faz uma cópia imutável para o backing store e fecha a cápsula.
A selagem precisa tratar `EBUSY`, ausência de aliases graváveis em todos os
processos/threads e falha de selagem: nesse caso a cápsula é descartada e um
frame completo é pedido, **nunca se usa um buffer não selado**. Se o custo de
cápsulas estourar o limite de S2, o protocolo é abandonado; não se afrouxa a
segurança. Não há reuso de buffer entre origens; regiões do backing store são
por aba e zeradas/destruídas ao trocar. TOCTOU é inexistente por construção.

O compositor aplica z-order, clip retangular/inteiro e arredondado,
deslocamento/scroll inteiro e opacidade de grupo. **Transformações, opacidade,
clip e scroll de ancestrais sobre OOPIF** são aplicados pelo apresentador como
uma árvore de transformação hierárquica validada pelo controlador — o dono dos
pixels não “assa” a geometria do topo. Casos não representáveis (filtros sobre
OOPIF, transformações arbitrárias) ficam fora da v1 com degradação explícita. O
hit-testing usa a mesma cadeia validada.

O dano é coalescido a 1 frame por vsync (15–30 fps), com fila máxima de 2 frames
por aba; flood de dano de uma aba só afeta aquela aba. Crash do apresentador
recria a janela e pede frame completo às abas visíveis.

O apresentador só encaminha eventos X brutos ao controlador. O controlador faz
hit-test primeiro no chrome (geometria confiável) e depois na árvore de frames
validada; input de OOPIF vai direto ao processo do frame. O renderer de topo não
pode redirecionar clique para chrome, outra aba ou forjar ID de frame; pode
cobrir ou posicionar iframes, o que é o risco web conhecido de clickjacking e
não vaza dados cross-origin. Clipboard é mediado pelo controlador com gesto.

### 9.7 Mídia

O gate de mídia vem antes de escalar o engine. Decodificação H.264/AAC (MP4
progressivo e MSE) e VP8/VP9 (WebM) acontece no sandbox da aba; AV1 via dav1d é
opcional em resoluções baixas no E5300. Frames YUV ficam em um ring de shm na
cota da aba (ex.: 4 × 1,4 MiB em 720p); a conversão/rasterização local gera
tiles RGBA e só eles entram nas cápsulas seladas — não há cópia de vídeo por
IPC.

**H.264 720p30 é medido em S4 no E5300.** Se não sustentar, o alvo público do
Flame 2G é **480p30 garantido e 720p best-effort**, com degradação automática; se
480p30 também falhar, a ambição de vídeo é reduzida publicamente outra vez.
YouTube entra por H.264 progressivo/MSE sem EME, mas só é anunciado após S8.
EME/Widevine, WebGL/WebGPU acelerados e codecs pagos ficam fora da v1 com
mensagem explícita; licenciamento H.264 é um custo/risco aceito.

### 9.8 Ciclo de vida, checkpoint e abas protegidas

Aba oculta congela timers/rAF e libera cápsulas, display list, layout e cache
local. Após prazo ou pressão, a subárvore é morta. **O checkpoint durável deve
ser escrito antes da evicção ou do hard cap, nunca durante o OOM** (o OOM group
mata a subárvore antes de qualquer serialização). Ele cobre DOM serializado,
campos, contenteditable, seleção, scroll, snapshot Canvas 2D limitado e posição
de mídia, comprimido e com teto por aba; em janela privada não vai para disco.

O checkpoint não captura heap JavaScript, undo nem edição em andamento; e um
checkpoint periódico pode estar defasado. A UI avisa explicitamente que o estado
desde o último checkpoint pode se perder. Abas vivas com edição suja, áudio ou
câmera são **priorizadas**: até 3, com reserva-alvo de 128 MiB para a ativa e
`memory.low` de 64 MiB para ocultas protegidas. Como `memory.low` não garante
memória, o controlador evicta abas não protegidas antes; se uma aba protegida
exceder o hard cap, o OOM group mata só aquela subárvore e o controlador reabre
do checkpoint com aviso. **Nunca há diálogo durante OOM**, e campos/texto
recuperados valem até o último checkpoint.

### 9.9 Segurança e modelo de ameaça

Conteúdo é hostil: cada aba e cada OOPIF tem sandbox de syscalls, sem rede nem
filesystem persistente, capacidades mínimas, origens opacas isoladas e chave de
site PSL + porta não padrão. O controlador não parseia conteúdo nem pixels; o
apresentador não vê cookies/storage; o chrome de segurança é desenhado apenas
com ativos locais.

A TCB explícita inclui: controlador (autoridade de origem, cookies/storage,
políticas, input e orçamento), chrome de segurança mínimo, trabalhadores de rede
**para confidencialidade dos cookies do próprio site** (um trabalhador
comprometido pode capturar os cookies daquela origem, mas não os de outras, e o
parse de metadados de segurança fica no controlador), apresentador e o servidor
X. X11/XShm não é fronteira contra clientes X locais: keylogging e clipboard
global são riscos aceitos na v1, com Wayland no roadmap. O rasterizador
sandboxed de conteúdo não crítico não pode desenhar indicadores de segurança. O
protocolo de composição (validação de IDs/geometria, selagem, posse única,
rate-limit de dano) é fuzzado em S2/S3 com meta de zero escape; Rust confina o
`unsafe` à VM, aos decodificadores e ao rasterizador sandboxed.

## 10. Orçamentos e portas de qualidade

> **Nenhum número desta seção é uma medição do Flame Engine.** Todos são metas
> de projeto a validar nos gates S0–S10, exceto os valores marcados como baseline
> medida do FlameBrowser atual.

### 10.1 Custos fixos de referência (aritmética, não medição)

| Item | Conta | Observação |
|---|---:|---|
| Framebuffer 1024×768 RGBA | 3 MiB | 1024 × 768 × 4 bytes |
| Framebuffer 1280×1024 RGBA | 5 MiB | referência para reserva de XShm |
| Tile 64×64 RGBA | 16 KiB | 192 tiles cobrem a tela (3 MiB) |
| 20.000 nós DOM a 64 B | ~1,25 MiB | sem strings, atributos e valores de estilo |
| 3 buffers de viewport | 9 MiB | 3 × 3 MiB; parte da reserva de XShm |
| Ring YUV 720p | ~5,6 MiB | 4 × 1,4 MiB; cobrado na cota da aba |
| Backing store da aba visível | 3–6 MiB | cobrado no slice de controle |

### 10.2 Orçamento-alvo para 2 GiB (metas a validar em S0–S8)

| Bloco | Meta inicial | Política / gate |
|---|---:|---|
| `flame-control.slice` | 160–192 MiB | `memory.min`/`memory.low`; inclui chrome confiável, rede, apresentador e reserva de XShm |
| `flame-content.slice` | 1,0 GiB inicial (faixa 768 MiB–1,0 GiB até S0 fechar) | `memory.max` do pai = pool + guarda; `memory.high` ~0,9 GiB; `swap.max=0` |
| Reserva de OS/X/kernel/zygote/page cache | ≥ 576–832 MiB | medida em S0; X server fora do memcg entra nesta reserva |
| Subárvore de aba ativa | empréstimo dinâmico; alvo de referência ≤128 MiB | `memory.max` + `oom.group=1`; soma dos empréstimos ≤ pool − guarda |
| Aba leve / frame (referência de piso) | ≤16 MB privados / ≤12 MB | **não é o critério único**: S1 mede `memory.current` da subárvore inteira |
| Página de vídeo (YouTube) | **≤50 MB por aba em regime estável, ou menos** | meta de produto; mede subárvore cgroup + parcela de buffers compartilhados (DOM/JS, ring de vídeo, decodificadores, tiles/cápsulas, rede); validar em S4/S8; se não couber, otimizar/reduzir resolução ou codec, não elevar o alvo |
| Aba protegida | reserva-alvo 128 MiB (ativa), `memory.low` 64 MiB (oculta) | prioridade, não garantia; é teto de trabalho, não meta de consumo; hard cap ainda mata a subárvore |
| Cápsula de dano | <1 MiB típica, teto 4 MiB | cobrada na aba; S2 limita custo a ≤10 ms/frame ou ≤20% de CPU a 15 fps |
| Envelope mínimo | 3 abas vivas + 6 OOPIFs + 1 visível | deve caber no pool; S1 mede a subárvore inteira |

O juiz observou que 1,0 GiB de conteúdo + 192 MiB de controle = 1.216 MiB
deixam ~832 MiB para kernel, X, WM, systemd, fontconfig, dbus, page cache e
outros aplicativos. **S0 precisa fechar essa conta com margem**; se não fechar,
o pool de conteúdo e/ou o envelope são reduzidos publicamente antes de S1, ou a
aprovação caduca. `memory.low`/`memory.min` não reservam alocação nem impedem
OOM.

### 10.3 Portas de qualidade e critérios de abandono

| Gate | O que mede | Critério de aprovação | Critério de abandono / ação |
|---|---|---|---|
| **S0 — plataforma** | cgroup v2 delegado no Arch alvo; OOM de subárvore mata só a aba; controlador/apresentador sobrevivem; contabilidade fechada de rede/X/zygote/page cache/slab | OOM de aba não derruba irmãs nem TCB; `memory.current` das subárvores e reservas fecha em 2 GiB | Sem cgroup delegado não há produto; se a contabilidade não fechar, reduzir pool/envelope publicamente ou **caducar a aprovação** |
| **S1 — zygote/COW** | piso real e custo de recriação; **`memory.current` da subárvore inteira**, não só RSS privado | Envelope 3/6/1 cabe no pool com margem; recriação aceitável no E5300 | Após uma rodada de otimização, recalcular envelope e reavaliar o produto publicamente |
| **S2 — composição** | fuzzing de geometria/IDs; custo de cápsulas seladas; `EBUSY`/falha de selagem; flood de dano | Zero escape; ≤10 ms/frame ou ≤20% de CPU a 15 fps; nenhum buffer não selado usado | Abandonar o protocolo de cápsulas; **não** relaxar segurança com cópia sem selo |
| **S3 — TCB** | revisão de superfície, fuzzing de rede/chrome, crash/restart de cada serviço, modelo de captura de cookies por trabalhador | Serviços reiniciam sem derrubar o navegador; nenhum achado crítico aberto | Corrigir antes de avançar; achado crítico de isolamento para o programa |
| **S4 — mídia** | H.264 720p30 e 480p30 no E5300, CPU/quadros, decoder sandbox, **RAM da página de vídeo por aba** | 480p30 estável; 720p medido; **≤50 MB por aba em regime estável (meta de produto)**, medindo subárvore + buffers compartilhados | Se 480p30 falhar, reduzir publicamente a ambição de vídeo; se a RAM estourar 50 MB, otimizar buffers/caches e, se preciso, reduzir resolução/codec/escopo — não subir o alvo |
| **S5 — VM/engine core** | piso de isolate, benchmarks JS na linha de base sem SSE4.1, primeira página estática fatiada | Piso e desempenho compatíveis com o envelope | Falha → reduzir escopo ou parar antes do engine completo |
| **S6 — páginas reais** | S6a Wikipédia estática; S6b Wikipédia com CSS/JS; S6c GitHub; páginas reais além de WPT | Renderização, input e memória dentro do envelope | Falha → reduzir escopo público ou parar |
| **S7 — SPAs** | Gmail e Docs | Uso real dentro do envelope declarado | Não anunciar compatibilidade antes de passar |
| **S8 — YouTube** | reprodução H.264/MSE sem EME; **RAM por aba em regime estável** | Funciona no alvo público de mídia; **≤50 MB por aba (ou menos)** medindo subárvore cgroup + parcela compartilhada, no E5300 e em máquina forte | Não anunciar compatibilidade antes de passar; se estourar o orçamento, otimizar ou reduzir escopo, nunca elevar o alvo silenciosamente |
| **WPT por fase** | fase 1: parse HTML/CSS, seletores e cascata; fase 2: DOM/eventos; fase 3: flex/grid/animações | ≥95% / ≥90% / ≥85% do subconjunto da fase; 24 h de fuzzing sem crash conhecido | Abaixo da meta → corrigir ou reduzir escopo declarado |
| **Desempenho** | feedback de chrome; frame de scroll; primeira pintura local; watchdog | ≤50 ms p95 no chrome; ≤66 ms p95 (15 fps) no scroll; ≤2 s até primeira pintura local em página de teste; heartbeat de 2 s | Falha → fatiar mais, reduzir alvo ou abandonar a promessa |
| **S9 — aceleração por hardware (roadmap 8G+, não é gate do 2G)** | backend GPU para rasterização/composição/decodificação; VRAM/GEM na contabilidade; sandbox do serviço de GPU; fallback automático para software; **RAM/VRAM/CPU/GPU totais** | Ganho mensurável no E5300 para cima sem perder isolamento, orçamento, validação de pixels e fallback; **não aumenta RAM total nem VRAM/CPU por página** frente ao caminho software; mesmos testes de segurança/compatibilidade | Se não fechar ou inflar consumo, o produto permanece em software; aceleração não é anunciada |
| **S10 — recursos de hardware forte (roadmap 8G+)** | WebGL/WebGPU, EME/DRM, 1080p/high-DPI, codecs extras, envelope 12 abas/16 OOPIFs; orçamentos por classe de resolução/feature | Passa nos mesmos gates de segurança, memória, CPU/GPU e compatibilidade, com matriz pública própria; consumo por página permanece limitado por orçamento declarado, não proporcional à RAM da máquina | Se não fechar, continua roadmap; nada é prometido para o 2G |
| **Eficiência comparativa (transversal)** | PSS/cgroup por aba, CPU ociosa, CPU/GPU por quadro, VRAM no E5300 e em máquina forte, contra baseline FlameBrowser/WebKit e Brave | Consumo por página dentro dos alvos (YouTube ≤50 MB/aba; leves ≤16/12 MB de referência), ócio sem trabalho, ganho mensurável frente ao baseline | Abaixo do alvo ou regressão → otimizar, desligar recurso ou reduzir escopo; **nunca elevar o alvo porque o hardware é mais forte** |

WPT de subconjunto **não substitui** os testes de S6–S8; a compatibilidade
anunciada é exatamente a matriz pública validada nesses gates. S9/S10 são
explicitamente **pós-S8** e não alteram o contrato de escopo do Flame 2G. O
invariante de baixo consumo (9.1.2) vale para todos os perfis e gates: hardware
melhor aumenta a capacidade declarada (abas, resolução, recursos), não o consumo
por página.

## 11. Plano de construção e riscos

### 11.1 Sequência incremental

O engine é construído em **fatias verticais**, e o stack não é construído
inteiro antes do primeiro site real. A ordem segue os gates da seção 10:

1. **Fase 0 — contrato de produto (antes de S1).** Aceite formal e público do
   Flame 2G pelo patrocinador: 3 abas vivas, 6 OOPIFs, 1 visível, 480p30
   garantido, sem EME/DRM/WebGL no v1; 8G+ como roadmap; Gmail/Docs/YouTube
   fora do anúncio até S7/S8. Publicar matriz de suporte e `about:engine`.
2. **Fase 1 — provas de plataforma (S0–S2).** Antes do engine: delegar cgroup
   v2, provar OOM por subárvore e contabilidade fechada de rede/X/zygote;
   construir o zygote limpo e medir o piso real da subárvore; fechar o contrato
   de composição selada, fuzzar geometria/IDs e medir o custo das cápsulas. Se
   S0 não fechar a conta ou S2 estourar o custo, o projeto para ou recalcula o
   envelope publicamente.
3. **Fase 2 — núcleo do engine (S5–S6a).** VM JavaScript reutilizada atrás do
   adaptador com allocator hooks/GC/interrupção, decodificadores em sandbox,
   núcleo Rust compacto, uma fatia vertical que já renderiza a Wikipédia estática
   no navegador com cgroup, sandbox e composição reais.
4. **Fase 3 — páginas e recursos (S6b–S8).** Wikipédia com CSS/JS, GitHub, SPAs
   e YouTube/MSE; S3 e S4 correm em paralelo desde a fase 1, porque TCB e mídia
   são gates de viabilidade, não acabamento.
5. **Fase 4 — escala e aceleração (roadmap 8G+, depois de S8).** Primeiro
   consolidar o Flame 2G em software (referência e fallback); depois habilitar
   por perfil e detecção de capacidade: envelope 12 abas/16 OOPIFs, 1080p/high-
   DPI, backend GPU para rasterização/composição/decodificação, WebGL/WebGPU,
   EME/DRM e codecs extras. Cada avanço passa por S9/S10, com GPU sandboxed,
   VRAM/GEM contabilizados, validação de pixels preservada e fallback automático
   para software, **sem aumentar o consumo de RAM/CPU/GPU por página**; hardware
   potente compra mais capacidade declarada, não desperdício. O mesmo engine
   roda dos hardwares mais limitados e resoluções baixas às máquinas potentes;
   nenhum recurso de hardware forte é anunciado antes de seu gate.

#### 11.1.1 Status do protótipo (dez/2026)

Existe um workspace Rust em `engine/` com três crates, ainda sem JavaScript, sem
mídia e **sem integração com a interface GTK** (o navegador segue no WebKit):

- **`flame-platform`**: gerenciador de cgroup v2 (`flame-control.slice` /
  `flame-content.slice` / `tab-<id>` com `memory.max`, `memory.oom.group=1` e
  `swap.max=0`), sandbox (no_new_privs, namespaces, seccomp deny-list), zygote
  single-thread com fork + handshake e `flame-s0-selftest`. O selftest matou
  topo+OOPIF de uma aba sem afetar a irmã nem o controlador, mas a contabilidade
  completa de rede/X/zygote/page cache ainda não foi fechada: S0 **não** está
  formalmente aprovado.
- **`flame-core`**: geometria inteira, protocolo de cápsula selada (`FCLP`,
  tiles 64×64, teto de 4 MiB/240 tiles por cápsula) e apresentador com
  validação de IDs/geometria/sequência; fuzz do parser incluído. O custo no
  E5300 e o gate S2 ainda precisam ser medidos.
- **`flame-engine`**: núcleo de conteúdo reescrito; a fatia vertical anterior foi
  substituída. Fluxo: HTML5 incremental → DOM em arena (handles u32) → CSS com
  blocos preguiçosos, estilos compartilhados e invalidação por dependência →
  layout dirigido pelo DOM (bloco, inline, flex, grid, tabela, colunas, floats,
  posicionados) com fragmentos imutáveis em cache → display list da região
  visível → hash por tile → raster só do que mudou, direto na cápsula selada.
  A rede (`net/`) roda em processo próprio sobre a libcurl, com cache, cookies,
  CORS/ORB e bloqueio de anúncios.

O que falta, em ordem:

1. **JavaScript** (`js/mod.rs`): só assinaturas vazias; scripts são ignorados. O
   plano é QuickJS via `rquickjs-sys`, com o DOM quente em Rust e um prelúdio JS
   avaliado uma vez no zygote e compartilhado por COW.
2. **Modo `--zygote`**: um processo de conteúdo por documento, protocolo com a
   interface, sandbox/Landlock/cgroup. Hoje só existe `--shot`, que **não**
   aplica sandbox.
3. **Interface**: `flameview.c/.h`, roteamento por aba em `main.c` e compilação do
   motor em `compile`, mantendo o WebKit como alternativa.
4. iframes, animações, texto em SVG, CSP, canvas 2D, armazenamento, mídia.
5. Testes: os da fatia antiga foram removidos com ela; o `flame-engine` agora
   tem `tests/engine.rs` (URL, HTML/DOM, CSS, layout/pintura, sequência de
   cápsulas em `Page::frame` e `--shot` sobre `file://`). `flame-core` cobre
   `SealedCapsule::render` e `flame-platform` mantém os seus. Faltam testes de
   rede/input/formulários e fuzz de HTML/CSS.

Entrada, foco, seleção e formulários (`page/input.rs`, `page/form.rs`) compilam,
mas ainda não foram exercitados. A verificação visual contra o Firefox cobriu
example.com, Hacker News e um artigo da Wikipédia, sem JavaScript.

Uso: `cd engine && cargo run --profile fast -p flame-engine -- --shot URL saida.png
[--size LxA] [--scale N] [--scroll Y] [--full] [--wait ms] [--no-js] [--dark]`.

### 11.2 Complexidade e equipe

Cinco papéis de processo, cgroups delegados com subárvore por aba, zygote,
protocolo de cápsulas seladas, compositor hierárquico, decodificação de mídia e
suíte WPT formam um programa multi-anos para uma equipe pequena. O fatiamento
existe para que cada gate possa **encerrar ou reduzir o escopo cedo**, não para
prometer que o escopo completo cabe em pouco tempo. Reutilizar VM, TLS/rede e
codecs atrás de interfaces reduz o custo, mas não elimina a complexidade de
integração, sandbox e compatibilidade.

### 11.3 Riscos, mitigações e critérios

| Risco | Impacto | Mitigação / decisão |
|---|---|---|
| Delegação cgroup v2 no Arch falha sem root; helper privilegiado amplia TCB | S0 não passa | Gate S0; helper mínimo e auditado; sem cgroup não há produto, não há fallback frágil |
| Contabilidade de rede/X/zygote/page cache/slab não fecha em 2 GiB | Aprovação caduca | Trabalhadores de rede e buffers cobrados na subárvore da aba ou backpressure duro; reserva medida para X/zygote/OS; reduzir pool/envelope publicamente ou parar |
| OOM do pai escolhe vítima errada | Aba errada morre ou TCB é atingida | Subárvore `tab-<id>` com `memory.oom.group=1`; `memory.max` do pai > soma dos filhos + guarda; PSI/evicção preventiva; `memory.high` não é usado como notificação |
| Serviço de rede comprometido captura cookies | Sessão de uma origem vaza | TCB explícita; cookies só por origem para trabalhadores isolados; parse de metadados de segurança no controlador; sandbox sem filesystem; risco declarado no modelo de ameaça |
| Cápsulas seladas custam caro no E5300 (memfd/mmap/page faults/cópia) | S2 reprova | Medir cedo com orçamento ≤10 ms/frame ou ≤20% de CPU a 15 fps; tratar `EBUSY`/falha de selagem; se falhar, abandonar o protocolo, nunca copiar sem selo |
| Transforms/opacidade/clip/scroll de ancestral sobre OOPIF | Pintura e hit-test divergem | Árvore de transformação validada pelo controlador e aplicada pelo apresentador; casos não representáveis e filtros sobre OOPIF fora da v1 com degradação explícita |
| Chrome sandboxed forja URL/cadeado/diálogo | Phishing de UI | Chrome de segurança desenhado por componente confiável mínimo com ativos locais; rasterizador sandboxed só para conteúdo não crítico |
| X11 keylogging e clipboard global | Vazamento local | Risco aceito na v1; apresentador sem rede/storage; clipboard mediado por gesto; Wayland como evolução |
| SSO/captcha/3-D Secure exigem mais de 6 OOPIFs | Sites quebram | Limitação declarada do envelope, não bug escondido; nunca co-localizar origens à força; usuário libera espaço |
| Abas ocultas congeladas e descarte perdem estado de SPA | Trabalho perdido | Checkpoint antes da evicção/hard cap, nunca durante OOM; aviso exato do que pode se perder; privada sem disco; aceitar limitação ou manter a aba priorizada |
| `memory.low` não garante abas protegidas | Aba pinada morre no hard cap | Prioridade, não garantia; evictar não protegidas antes; se estourar, OOM group mata só a subárvore e reabre do checkpoint com aviso; sem diálogo durante OOM |
| Mídia 720p/480p no E5300 sem SSE4.1; H.264/VP9/AV1; licença H.264 | S4 reprova ou custo legal | Gate S4 antes de escalar; 480p30 garantido / 720p best-effort; AV1 opcional em baixa resolução; patentes H.264 como risco aceito; EME/WebGL fora da v1 |
| WPT de subconjunto não representa sites reais | Falsa sensação de compatibilidade | S6 inclui páginas reais (Wikipédia estática, com CSS/JS, GitHub); S7/S8 para Gmail/Docs/YouTube; nada é anunciado antes do gate |
| Aceleração por hardware vira outro engine ou quebra contabilidade/segurança | Perda do piso, do orçamento ou do isolamento em máquinas potentes | Backend GPU opcional atrás de interface, CPU como referência e fallback obrigatório; serviço de GPU sandboxed; VRAM/GEM contabilizados; dispatch de ISA em runtime (binário base sem SSE4.1); gates S9/S10 antes de qualquer anúncio; aceleração é roadmap 8G+, não requisito do 2G |
| Hardware forte infla consumo por página (RAM/VRAM/CPU/GPU) | Perda do invariante de baixo consumo e regressão frente ao baseline | Orçamentos por página/classe declarados independentes da RAM da máquina (meta YouTube ≤50 MB/aba; leves ≤16/12 MB de referência); benchmarks comparativos em E5300 e máquina forte; VRAM/GEM na contabilidade; recurso que estoura orçamento é desligado ou reduzido, nunca o alvo é elevado |
| Complexidade multi-anos e orçamento de equipe | Projeto não termina | Fatiamento vertical, critérios objetivos de abandono em cada gate; reutilizar componentes de plataforma; parar cedo se S0/S1/S2/S4 falharem |

**Riscos aceitos pelo conselho (explícitos):** keylogging e clipboard global sob
X11/XShm; falha de SSO/captcha/3-D Secure acima do envelope; perda de estado em
SPAs congeladas; 480p e ausência de EME/WebGL na v1; licenciamento H.264;
complexidade multi-anos. **Condição de validade da aprovação:** aceite formal do
niche pelo patrocinador e fechamento da contabilidade de rede/X/zygote em S0;
caso contrário, a aprovação caduca.

## 12. Registro do conselho

| Rodada | Candidata | Tese central | Veredito | Objeção fatal / condição decisiva |
|---|---|---|---|---|
| 1 | **A** — monólito compacto de dois processos | broker/UI + um processo engine com todas as origens; arenas compactas, caches globais, snapshot lógico | **Rejeitada** | Sem isolamento de site real; processo único como unidade de crash/hang/OOM; snapshot de heap JS inviável; orçamento por aba não imponível |
| 2 | **B** — federação de processos por site | um renderer por site instance; OOPIFs; broker rasteriza/decodifica; caps por processo; pool reutilizável | **Rejeitada** | Broker no TCB de conteúdo; caps sem orçamento global síncrono; término por site, não por aba; isolamento por PSL irregular; mídia e ciclo de vida sem desenho |
| 3 | **C** — células de aba com pipeline de pixels | processo por aba + OOPIFs; renderer rasteriza/decodifica; zygote COW; tiles shm; concessões memfd; placeholder de iframe; pin/journal | **Rejeitada** | Concessões cooperativas não são limite do kernel; piso e fan-out não fecham em 2 GiB; broker ainda no TCB de pixels; journal não salva SPAs; mídia sem desenho |
| 4 | **D** — processos-caixa com orçamento kernel-first | cgroup v2 pai/folhas; apresentador separado; memfd selado one-shot; fallback memory cage; envelope 3/4/1; 480p/720p; checkpoint DOM | **Rejeitada** | OOM por folha, não por subárvore de aba; fallback memory cage quebra bibliotecas e não limita páginas físicas; controlador é monólito TCB; contrato de composição incompleto (OOPIF, input, chrome, `F_SEAL_WRITE`); envelope e escopo não sustentam “compatibilidade ampla” |
| 5 | **E** — perfil 2G oficial, orçamento por árvore de aba e TCB mínima | escopo público reduzido; 5 papéis; cgroup v2 obrigatório sem fallback; subárvore `tab-<id>` com `oom.group`; cápsulas seladas; envelope 3/6/1; gates S0–S8 | **Aprovada com condições** | Aprovação válida apenas com aceite formal do nicho pelo patrocinador e se S0 fechar contabilidade de rede/X/zygote/XShm/página compartilhada; correções contratuais sobre autoridade de origem vs. serviço de rede, chrome de segurança confiável, transformações hierárquicas sobre OOPIF, proibição de cópia sem selo, checkpoint antes da evicção e limite de abandono do protocolo em S2 |

**Resultado final.** O conselho rejeitou quatro candidatas antes de aprovar, na
quinta rodada, um contrato de arquitetura para o **Flame 2G** — um navegador
explicitamente reduzido em escopo, com cgroup v2 obrigatório, OOM determinístico
por subárvore de aba, TCB mínima com serviços separados, composição por origem
com cápsulas seladas e gates mensuráveis de abandono. A aprovação é condicional
e não converte o Flame 2G em um navegador de “compatibilidade ampla”: isso fica
para o roadmap do perfil 8G+. O baixo consumo de RAM/GPU/CPU é invariante em
todos os perfis e hardwares — a meta pública é ≤50 MB por página de YouTube em
regime estável, ou menos, validada em S4/S8. Todos os orçamentos deste documento
continuam sendo **metas a validar**, não medições.
