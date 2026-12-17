# remote-coding — plano

Controlar o PC pelo celular: ver a tela ao vivo (com zoom), mexer nela, e pedir
coisas a um Claude que roda no PC com acesso ao sistema todo — terminal,
navegador, pastas, qualquer janela.

O PC faz tudo; o celular é só controle remoto. A conta do Claude existe só no
PC.

> Este arquivo é a fonte da verdade do design. Decisões e o porquê delas:
> seção [Decisões](#decisões) (e um ADR em `docs/decisions/` quando uma decisão precisar de mais que uma linha).
> Como trabalhar no repositório: `CLAUDE.md`.

## Abordagem: híbrida

O chat com o Claude **não é feito aqui**: usa o **Remote Control** do Claude
Code (`/remote-control` ou `claude remote-control`), que já liga o app Claude do
Android a uma sessão rodando no PC — mensagens, aprovações, diffs, notificações,
sem abrir porta nenhuma.

O que o Remote Control não faz, e é o que este projeto faz:

1. **Dar ao Claude mãos no desktop** — um servidor MCP com ferramentas de tela,
   mouse, teclado e janelas, para qualquer sessão do Claude Code (inclusive as
   do Remote Control).
2. **Mostrar a tela do PC no celular** — uma PWA com a tela ao vivo, zoom e
   controle direto por toque.

No celular, então, são dois apps: o **Claude** (conversa) e a **PWA
remote-coding** (tela). Alternar entre eles incomodou: na fase 7 o chat entra
no próprio app ([Fase 7](#fase-7--chat-e-voz-no-app-v200)), e o app do Claude
fica opcional.

```
 Celular
 ├── app Claude ──────── Remote Control (Anthropic, só saída do PC) ──┐
 │                                                                    ▼
 │                                                    sessão `claude` no PC
 │                                                       │ stdio (MCP)
 │                                                       ▼
 │                                         remote-coding mcp  ── X11 ──┐
 │                                                                     │
 └── PWA remote-coding                                                 │
       │ HTTPS + WebSocket                                             │
       ▼                                                               │
     Cloudflare Access → cloudflared_tunnel → nginx_proxy              │
       │                                                               │
       ▼                                                               ▼
     remote-coding serve ── captura de tela / input ──────────── desktop X11
```

## Componentes

Um binário só, `remote-coding`, com subcomandos. A parte de desktop (captura e
input) é compartilhada entre os dois papéis.

### 1. Desktop (biblioteca interna)

Captura de tela via X11 (SHM) e input via XTest, atrás de traits
(`ScreenSource`, `InputSink`): implementação X11 agora, fakes nos testes, e
Wayland no futuro se a sessão mudar.

### 2. Servidor MCP (`remote-coding mcp`)

Servidor MCP por stdio (crate `rmcp`) que roda **dentro do container do
projeto** (`docker-compose.yml`, `make up` / `make down`). O Claude Code fica no
host; o registro, com escopo de usuário, é
`claude mcp add --scope user desktop -- docker exec -i remote-coding remote-coding mcp`
(`make mcp-register`). O container é o liga/desliga:

- **Ligado:** toda sessão do Claude Code no host, inclusive as do Remote
  Control, tem as ferramentas de desktop.
- **Desligado:** o `docker exec` falha, o servidor aparece como falho e as
  sessões ficam sem as ferramentas. O Remote Control comum continua
  funcionando, só sem mexer no PC.

O container recebe só o necessário, por sockets: o X (`/tmp/.X11-unix` e o
cookie do `XAUTHORITY`), o barramento D-Bus da sessão (para o `systemd-run
--user`, que abre apps, URLs e arquivos **no host**, como o usuário) e as pastas
de `.desktop` só para leitura. Roda com o UID do usuário e sem rede.

| Ferramenta | O que faz |
| --- | --- |
| `screenshot` | imagem da tela, de um monitor ou de uma janela, redimensionada |
| `click(x, y, botão)` / `scroll` / `drag` / `move` | mouse |
| `type(texto)` / `paste(texto)` / `key(combinação)` | teclado; `paste` cola pela área de transferência |
| `list_windows` / `focus_window` / `close_window` | janelas (EWMH) |
| `open_app(nome)` / `open_url(url)` / `open_path(caminho)` | `xdg-open`, `.desktop` |

- **Coordenadas:** o `screenshot` informa a escala usada; `click` recebe
  coordenadas na imagem e converte para a tela real. Erro de escala é o bug
  clássico desse tipo de ferramenta: testado com fakes de resoluções variadas.
- **Permissões:** pelo próprio sistema do Claude Code. `screenshot` e
  `list_windows` liberados; o que clica, digita ou fecha pede aprovação — que
  chega no celular pelo Remote Control.
- **Navegador:** para páginas web o Claude in Chrome (`--chrome`) já é melhor
  (lê o DOM); o MCP de desktop cobre o resto (apps, janelas, diálogos do
  sistema).

### 3. Tela no celular (`remote-coding serve` + PWA)

Daemon HTTP/WS (axum + tokio) em `127.0.0.1:8084`, servindo a PWA e a tela.

- **MVP:** captura → JPEG → WebSocket binário. Só manda quando a imagem muda;
  fps adaptativo (2–10); qualidade e escala ajustáveis. Backpressure: frame
  velho é descartado, vale sempre o mais recente.
- **PWA:** TypeScript estrito + Vite, sem framework pesado. `<canvas>` com
  pinch-zoom e pan; duplo toque alterna tela inteira ↔ 100%. Tipos do protocolo
  gerados do Rust (`ts-rs`): mudou uma mensagem, o TypeScript para de compilar.
- **Controle direto:** toque = clique, toque longo = botão direito, dois dedos =
  scroll, teclado virtual. Para quando é mais rápido clicar do que explicar.
- **Depois:** H.264 com WebCodecs (menos banda fora de casa); destacar na tela
  onde o Claude acabou de clicar/digitar.

### 4. Sempre disponível

Para não depender de um terminal aberto: serviços `systemd --user` na sessão
gráfica — `remote-coding serve` e `claude remote-control` (modo servidor, abre
sessões novas pelo celular numa pasta escolhida).

## Segurança

O Remote Control cuida da segurança do chat (só conexões de saída, credenciais
de curta duração, opção de dispositivos confiáveis). O que é deste projeto é a
**PWA da tela**, que permite ver e controlar o desktop — tão sensível quanto o
próprio Claude. Camadas, de fora para dentro:

1. **Cloudflare Access.** Aplicação no Zero Trust cobrindo o subdomínio, com
   política "só o meu e-mail". Quem não passou nunca chega ao túnel.
2. **JWT do Access validado no daemon.** Toda requisição precisa do
   `Cf-Access-Jwt-Assertion` válido (assinatura, `aud`, expiração). O que chegar
   à origem sem passar pelo Cloudflare é recusado.
3. **Dispositivo pareado.** Pareamento só **na frente do PC**:
   `remote-coding pair` mostra um QR com código de uso único (2 min). Ler o QR
   prova presença física — é o "autenticação só local". O celular recebe um
   token de dispositivo (256 bits; o PC guarda só o hash).
4. **TOTP (2FA).** `remote-coding totp-setup` cria o segredo (QR para
   Aegis/Google Authenticator). Abrir sessão exige token + código TOTP; a sessão
   expira. Tentativas erradas: limite e bloqueio temporário.
5. **Revogação a qualquer momento pelo PC.** `remote-coding devices revoke <id>`
   invalida o token **e derruba as conexões abertas** daquele dispositivo.
6. **Ver ≠ controlar.** O controle direto é uma permissão à parte, que pode ser
   desligada no PC sem afetar a visualização.
7. **Kill switch.** `remote-coding stop` e um atalho global no PC derrubam
   tudo; botão no celular encerra a própria sessão.
8. **Auditoria.** Log JSONL: logins, pareamentos, revogações, cada ação de
   controle direto e cada ferramenta do MCP usada.

Do lado do MCP: **prompt injection** — o Claude vai ler telas e páginas, e texto
na tela não é ordem. A aprovação de clique/digitação (item 2 dos componentes)
é a rede de segurança. As regras globais (`~/.claude/CLAUDE.md`: nada em PROD,
nada de `kubectl`) valem em toda sessão, inclusive as do Remote Control.

Segredos (TOTP, hashes de token, chave de sessão) em
`~/.local/share/remote-coding/`, permissão `600`, fora do repositório.

## Rede e acesso externo

- **Contexto seguro:** PWA (service worker) exige HTTPS, então o caminho padrão
  é sempre o domínio via Cloudflare, mesmo em casa.
- **Desenvolvimento:** `adb reverse tcp:8084 tcp:8084`: o `localhost` do
  celular vira o PC, e `localhost` conta como contexto seguro. De preferência
  pelo **adb sem fio** (Opções do desenvolvedor → Depuração por Wi‑Fi;
  `adb pair` uma vez, depois `adb connect IP:porta` e o `reverse`), sem cabo
  e sem expor a porta na rede local. A porta do `connect` muda quando a
  depuração sem fio é religada.
- **Do nginx ao daemon:** os dois em container, na `proxy_net`; o nginx manda
  para `remote-coding:8084`. Sem porta publicada no PC.
- **Rota:** subdomínio novo no túnel + `nginx/conf.d/13-remote.conf` com
  WebSocket.
- **Tela pelo túnel:** WebSocket, não WebRTC — o túnel do cloudflared não passa
  UDP.
- **Guia do Cloudflare:** `docs/cloudflare-access.md`, escrito na fase 4, passo
  a passo, configurando junto.

## Fases

Cada fase termina com tudo testado, documentado e `make check` verde.

### Fase 0 — Fundação ✅
- Workspace Rust (`crates/remote-coding`; os outros crates nascem nas suas
  fases), lints iguais aos do rpg (clippy `all` + `pedantic`, `missing_docs`,
  `unsafe` proibido), `Makefile` com `make check`.
- Regra de comentários no commit: `scripts/stale-comments.py` (adaptado do rpg,
  com `--staged`), hook do Claude Code que segura o commit até a revisão, hook
  de git para commits à mão (ver `CLAUDE.md`, "Comments").

### Fase 1 — MCP de desktop ✅
- `crates/desktop` (X11 + fakes) e `remote-coding mcp` com as ferramentas.
- Container do projeto + registro via `docker exec` (ver "Servidor MCP").
  Permissões: `screenshot` e `list_windows` liberados no `~/.claude/settings.json`;
  o resto pede aprovação.
- Ferramentas além da tabela: `key` aceita `repeat`; `screenshot` aceita
  `max_width`/`max_height`. `open_app` acha o app pelo nome do menu, nome
  traduzido, id do `.desktop` ou parte única de um deles.

### Fase 2 — Tela ao vivo (localhost) ✅
- `remote-coding serve` + PWA: tela em JPEG, zoom/pan, controle direto.
- Só `127.0.0.1`; testado no PC (Chrome headless) e no celular (adb sem fio):
  tela, toques e digitação. Com o teclado aberto, a página encolhe acima dele
  e a vista segue o último ponto tocado.
- O daemon é o processo principal do container (`make up`); porta publicada só
  em `127.0.0.1:8084`.
- Gestos: toque = clique; toque longo = botão direito; arrastar = mover a
  vista; pinça = zoom; dois dedos juntos = scroll no PC; duplo toque = zoom
  tela inteira ↔ 100%. Clique duplo no PC: botão "2×" da barra (o próximo
  toque vira clique duplo). Barra: teclado, 2×, Esc, Super, tela inteira.
  Na v2.1.0: duplo toque = clique duplo no PC e o "2×" saiu; o zoom
  fica na pinça e no botão de tela inteira (⛶).

### Fase 3 — Autenticação e segurança ✅
- Pareamento por QR, TOTP, tokens de dispositivo, revogação com desconexão,
  limite de tentativas, sessões com expiração, ver ≠ controlar, auditoria,
  kill switch.
- Testado: regras em testes unitários (relógio movido à mão), API e stream
  ponta a ponta com o desktop falso, e o fluxo inteiro num Chrome headless
  contra um daemon descartável (pareia, erra e acerta o código, vê a tela,
  `control off`, `revoke` derruba na hora).
- **Primeira vez:** `make totp-setup` → ler o QR no Aegis/Google
  Authenticator → `make totp-confirm CODE=…` → `make pair NAME=…` → ler o QR
  com a câmera do celular → digitar o código do app.
- Kill switch: `make down` (decidido: sem atalho global); no celular, o botão
  ⏻ encerra a própria sessão.

### Fase 4 — Acesso externo ✅ (v1.0.0; falta só o teu primeiro login pelo domínio no celular)
- **Ligar / desligar:** `make online` / `make offline` no remote-coding; para
  o domínio, também `make up-d` / `make down` no `my-server` (o proxy).
- JWT do Access, rota no túnel, server block no nginx,
  `docs/cloudflare-access.md`, serviços `systemd --user` (daemon e
  `claude remote-control`).
- Duas entradas, escolhidas no menu ⋯ do app: **domínio**
  (`https://remote.shiraori-games.com`, Access → túnel → nginx →
  `remote-coding:8084` na `proxy_net`, JWT conferido em toda requisição) e
  **local** (`http://localhost:8084` no celular → `make phone` →
  `local.sock` na pasta de dados). Cada uma é uma origem: pareia uma vez
  cada (`make pair`, `make pair LOCAL=1`).
- Testado com fakes: tokens válidos, forjados, de outra aplicação, de outro
  time, expirados, sem assinatura; outro host com token válido; socket
  local; daemon que se recusa a subir sem Access fora do loopback; ping a
  cada 30 s com a tela parada.

### Fase 5 — Para outras pessoas ✅ (v1.1.0, primeira versão pública)
Qualquer pessoa com Linux em X11 instala no próprio PC, sem domínio nem conta
no Cloudflare: o caminho principal é o local (adb); o domínio fica opcional.

- **Nada fixo da máquina do Rafael:** pasta das sessões do Remote Control
  escolhida na instalação (`make service-install WORKDIR=…`, padrão `~`);
  `proxy_net` só no modo domínio (`docker-compose.domain.yml`, usado quando
  existe `.env`); montagens de flatpak, snap e `~/.local/share/applications`
  só quando a pasta existe (senão o Docker as criaria como root na home);
  guia do Cloudflare com nomes genéricos.
- **Instalador guiado (`make install`, `scripts/setup.py`):**
  1. Diagnóstico sem mudar nada: Linux, sessão X11, Docker e Compose, grupo
     `docker`, systemd de usuário, `make`, `claude` (logado), `adb`. Cada
     falha vem com o jeito de resolver.
  2. Correções, uma a uma, só com o "sim" da pessoa (ex.: instalar o `adb`
     pelo apt/dnf/pacman). O que mexe em permissão do sistema (grupo
     `docker`, trocar para Xorg) é só explicado, nunca feito.
  3. Configuração: pasta das sessões, imagem, unidade do Remote Control,
     registro do MCP, TOTP (instalar o app autenticador, ler o QR, confirmar
     o código), celular por adb sem fio (opções do desenvolvedor, parear com
     código achando a porta pelo mDNS), `make pair LOCAL=1`, instalar o app
     pelo Chrome. Pode rodar de novo: pula o que já está feito.
  4. No fim, oferece o domínio (guia do Cloudflare) para quem quiser.
- **Reconexão automática do celular (`make phone`, `scripts/phone.py`):**
  com o `make online`, um vigia (`remote-coding-phone.service`) confere a
  cada poucos segundos se o celular está no adb com o `adb reverse` de pé.
  Caiu (Wi-Fi trocou, modem reiniciou, o adb reiniciou), ele procura o
  celular na rede pelo mDNS e reconecta sozinho, como primeira medida.
  Se não achar em 1 minuto, avisa no PC (notificação) e o app no celular
  mostra o que fazer: voltar ao mesmo Wi-Fi do PC e religar a Depuração sem
  fio. Continua tentando; quando volta, avisa que reconectou. Celular que
  não apareceu desde o `make online` não é queda (pode estar pelo domínio):
  procura em silêncio.
- **Plano B manual em todo passo do instalador:** quando o automático falha
  (marca de celular, roteador de operadora que isola os aparelhos, distro
  diferente), mostra como fazer à mão e oferece "fiz, pode conferir" /
  "tentar de novo" / "parar". Só segue depois de conferir de verdade (o
  container está de pé, o celular aparece no adb…).
- **Privacidade dos prints:** antes de registrar as ferramentas de desktop,
  o instalador avisa que cada print vai para a Anthropic junto com a
  conversa, com tudo o que estiver na tela. Se a pessoa não aceitar, pergunta
  se quer seguir sem as ferramentas de desktop (a única perda: o Claude não
  clica nem digita no PC; ela usa a tela pelo app, à mão). Seguindo, nada é
  registrado e a limpeza nem é oferecida; `make mcp-register` liga depois.
  Recusando as duas, a instalação para.
- **Limpeza dos prints:** o Claude Code guarda cada print no disco
  (`~/.claude/projects/*/*/tool-results/mcp-desktop-blob-*.png`) e nunca
  apaga. O instalador explica e oferece `make cleanup-install`: um timer de
  hora em hora que apaga só esses prints com mais de 24 h. Opcional.
- **iPhone:** o instalador pergunta o celular antes de tudo. iPhone não tem
  adb: o caminho local não existe, só o domínio; o adb nem é exigido.
- **Imagem pronta:** a cada tag `vX.Y.Z` (igual à versão do crate), um
  GitHub Action publica a imagem para x86-64 no GitHub Container Registry
  (ARM fica de fora: quase ninguém usa, e emulado leva ~1 h; quem tiver ARM
  monta localmente). O `make up` usa a da versão em uso (baixa uma vez só); sem
  imagem publicada ou sem rede, monta aqui. Quem desenvolve põe `BUILD=1`
  no `local.mk` e monta o código atual sempre.
- Licença MIT; repositório e imagem públicos.
- Fora daqui por enquanto: Wayland, Tailscale.

### Fase 6 — Refinamentos
- **O que o Claude está fazendo, no app (v1.3.0):** cada ferramenta do MCP avisa o
  daemon (pelo socket de administração) quando começa e quando termina, e o
  daemon repassa aos celulares conectados. Acima da barra de ícones aparece
  "Claude está clicando…" enquanto roda e "Claude clicou · há 12 s" depois
  (some depois de 1 minuto). Assim não é preciso trocar para o app do Claude
  para saber se ele está trabalhando. Vai só o nome da ferramenta e um
  detalhe inofensivo: quantos caracteres (nunca o texto), as teclas, o app,
  o host do site, o nome do arquivo.
- **Barra de ícones com o celular deitado (v1.3.0):** em paisagem, vira uma coluna à
  direita, na faixa preta ao lado da tela, em vez de cobrir a parte de baixo.
- **Próxima versão: o chat dentro do app** (fase 7), para não alternar entre
  a tela e o app do Claude.
- **Colar (`paste`, v1.2.0):** o Slack (e outros apps Electron, editores ricos)
  processa uns 5 caracteres por segundo e embaralha ou perde teclas digitadas
  mais rápido. O `paste` põe o texto na área de transferência do X11 e aperta
  Ctrl+V (ou o atalho pedido, ex. Ctrl+Shift+V no terminal): o texto chega
  inteiro, de uma vez. O processo do MCP fica dono da seleção `CLIPBOARD` numa
  conexão e thread próprias, e serve o texto enquanto viver.
- **Atualizar (`make update`, v1.2.0):** leva o clone para a última versão publicada
  (tag `vX.Y.Z`) e religa com ela o que estava ligado: unidades, limpeza,
  container (imagem pronta da versão nova), vigia do celular. O `make online`
  avisa (terminal e notificação) quando sai versão nova; nada se atualiza
  sozinho. Quem tem a 1.1.0 dá um `git pull` e `make offline`/`make online`
  uma vez; dali em diante, `make update`.
- H.264 via WebCodecs, multi-monitor, destaque das ações do Claude na tela,
  atalho da PWA para abrir o app Claude.

### Fase 7 — Chat e voz no app (v2.0.0)
O app ganha o chat: texto ou voz, direto com o Claude Code do PC, sem passar
pelo app do Claude. O Remote Control continua, desligado por padrão, para quem
quiser (`make online` não o liga mais sozinho).

- **Serviço do chat no PC (`scripts/chat.py`, unidade
  `remote-coding-chat.service`):** o daemon roda no container, que não enxerga
  as pastas do PC nem o `claude`. Um serviço no PC, em Python sem dependências
  (como o vigia do celular), lista pastas, sobe e mantém as sessões do Claude
  Code e conversa com o daemon por um socket na pasta de dados (`700`). O
  daemon repassa tudo ao celular pelo WebSocket de sempre, com a mesma
  autenticação; em "só visualização", o chat fica bloqueado.
- **Claude Code em modo de integração:** `claude -p --input-format stream-json
  --output-format stream-json --include-partial-messages
  --permission-prompts host [--resume <id>]`, na pasta escolhida. Eventos
  estruturados: texto da resposta enquanto é escrito, cada ferramenta e o
  resultado, pedidos de permissão. Uma sessão por conversa aberta; mensagem
  enviada durante uma resposta entra na fila; botão de parar (interromper).
  As ferramentas de desktop (MCP, escopo de usuário) entram em toda sessão.
- **Escolher a pasta:** um botão do app abre a árvore de pastas do PC a partir
  da home: só pastas, sem as escondidas; o caminho selecionado no topo;
  "Abrir chat aqui". Qualquer pasta, não só a de projetos.
- **Aprovações no app:** sem o Remote Control, os pedidos de permissão chegam
  ao serviço (`--permission-prompts host`) e o app mostra um cartão com o que
  o Claude quer fazer, "Permitir" e "Negar". Modo da sessão escolhível: Ask
  (pergunta antes de mudar algo) ou Auto (o classificador do Claude Code
  aprova o que é seguro e pergunta o resto). Pedido sem resposta não trava
  para sempre: vence e é negado.
- **Sessões (o `/resume`):** um botão no chat lista as conversas daquela
  pasta (data e começo) para continuar. As do Remote Control também ficam no
  PC como sessões comuns (`~/.claude/projects/<pasta>/<id>.jsonl`), então
  nada se perde. O Claude Code não oferece essa lista a outros programas: o
  serviço lê os arquivos de conversa, e uma mudança no formato deles pode
  quebrar a lista até um ajuste (as conversas continuam lá).
- **Microfone:** botão 🎤 no chat, com o reconhecimento de voz do Chrome
  (Web Speech API, pt-BR): grátis, sem chave, texto aparecendo enquanto se
  fala; o Chrome encerra após silêncio e o app religa até tocar de novo. O
  texto fica na caixa para conferir antes de enviar (envio automático depois
  de uma pausa como opção). O áudio passa pelo Google. Plano B: Whisper no PC
  (large-v3-turbo cabe na RTX do autor; ~1 s por 10 s de fala).
- **Instalador e atualização:** sai o passo do Remote Control e a pergunta da
  pasta das sessões (agora escolhida no app); entra o serviço do chat. O aviso
  de privacidade passa a cobrir o que se digita e fala no chat (vai para a
  Anthropic) e a voz (passa pelo Google). O `make update` troca o Remote
  Control pelo chat em quem já instalou; `make remote-control-on` religa o
  Remote Control para quem quiser.
- **Etapas:** (1) serviço do chat, pasta, chat de texto ao vivo, aprovações,
  parar; (2) lista de sessões e retomada; (3) microfone; (4) instalador,
  `make online`/`make update`, documentação, v2.0.0. Tudo feito (v2.0.0): o
  serviço `scripts/chat.py` (fora do container, socket `chat.sock` na pasta
  de dados), o lado do daemon (`serve/chat.rs`: confere os comandos, repassa,
  devolve os eventos a todos os celulares e o chat até ali a quem chega
  depois), o painel do app (metade de baixo em pé, à esquerda deitado), a
  lista de conversas (🕘, com as últimas mensagens ao retomar), o microfone
  (🎤) e as respostas em Markdown. Ficou de fora o envio automático depois
  de uma pausa na fala: o texto sempre espera o ➤.
- **Remote Control em quem já tinha:** o `make update` vindo da 1.x mantém o
  Remote Control ligado (a unidade instalada é o que diz "ligado") e
  acrescenta o chat, avisando que `make remote-control-off` o desliga.
  Instalação nova não o instala.
- **Teste feito (Claude Code 2.1.352):** com `--permission-prompts host
  --permission-prompt-tool stdio`, cada pedido de permissão chega como
  `control_request` `can_use_tool` (ferramenta, entrada, descrição, sugestões
  de regra) e a resposta `allow`/`deny` volta pelo stdin (sem
  `--permission-prompt-tool stdio`, o pedido é negado sozinho). Leituras
  liberadas (como `ls`) não perguntam. As sessões ficam em
  `~/.claude/projects/<pasta>/<id>.jsonl`, marcadas `sdk-cli`; as do Remote
  Control, no mesmo lugar, marcadas `remote-control`. `--resume <id>` retoma
  com a memória da conversa. Testado depois, com o serviço: interromper
  (`control_request` `interrupt`) para a resposta e o chat segue; retomar
  mostra o fim da conversa e o Claude lembra dela. Falta testar: retomar uma
  sessão do Remote Control (aparece na lista como as outras); evitar retomar
  uma que o Remote Control ainda tenha aberta.

## Decisões

| Decisão | Por quê |
| --- | --- |
| Híbrida: chat pelo Remote Control (fases 1–6) | Chat, aprovações e notificações prontos e seguros; o projeto foca no que não existe (tela e desktop). |
| Fase 7: chat no próprio app, direto com o Claude Code do PC; Remote Control opcional | Alternar entre a tela compartilhada e o app do Claude cansava; com o chat ao lado da tela, a voz e as aprovações no mesmo lugar, o app do Claude vira opcional. A segurança do chat passa a ser nossa (TOTP, pareamento, rejeições testadas). |
| Chat pelo modo de integração (`stream-json`), não digitando num terminal (`tmux`) | Sem o Remote Control, o app mostra as respostas e as aprovações: eventos estruturados em vez de raspar a tela de um terminal. |
| Voz pelo reconhecimento do Chrome primeiro, Whisper no PC depois se preciso | Grátis, sem chave, bom em português e quase sem código; o Whisper (privado, melhor pontuação) custa modelo e placa de vídeo. |
| Serviço do chat no PC, fora do container | Só no PC estão as pastas e o `claude` logado; o daemon continua sendo a única porta do celular. |
| Modos do chat só Ask e Auto | Um seletor pequeno no celular; "aceitar edições" ficava entre os dois sem ganho claro. |
| O `make update` não desliga o Remote Control de quem já o usa | Tirar sem pedir quebraria o jeito de usar de quem atualiza (e pode ser a sessão que pediu a atualização); o aviso diz como desligar. |
| Microfone: uma fala por vez, religando após a pausa | O modo contínuo do Chrome no Android repete palavras; uma fala por vez, religada pelo app, não. |
| Duplo toque = clique duplo, sem o botão "2×" | Pedido do autor: o zoom já tem a pinça e o ⛶; o clique duplo pedia dois passos (o 2× e o toque). |
| Markdown das respostas lido em dados e desenhado só com nós de texto | Nada de uma resposta vira HTML; links só para http(s). |
| Rust | O compilador pega mais erros; um binário só, sem runtime. |
| PWA em vez de app nativo | Sem Play Store nem build Android; o Chrome já dá zoom e instalação. |
| MCP por stdio, dentro do container, alcançado por `docker exec` | O container ligado é a decisão de permitir controle remoto; desligado, nenhuma sessão tem mouse e teclado do PC, e o RC comum segue normal. `docker exec` em vez de HTTP: nenhuma porta aberta, nenhuma autenticação a mais. |
| Apps abertos pelo `systemd-run --user` do host | De dentro do container, `xdg-open`/`gtk-launch` abririam os apps no container. Pelo barramento da sessão, o systemd do usuário roda no host, com o `DISPLAY` da sessão. `--wait` devolve o status; `KillMode=process` não mata o app quando o helper sai. |
| PWA trabalha em pixels da tela; o daemon anuncia a geometria (`view`) | O celular converte o toque em coordenada da tela e manda; frame e toque nunca discordam do tamanho da imagem, mesmo quando o tamanho do frame muda no meio do zoom. O daemon confere se o ponto está na tela atual. |
| Daemon recusa `Host` e `Origin` que não sejam dele | Sem autenticação até a fase 3, qualquer página aberta no navegador do PC poderia abrir o WebSocket (CSWSH), ou um domínio apontando para 127.0.0.1 (DNS rebinding). Mais CSP e `X-Frame-Options: DENY`, contra a página ser emoldurada e ter os toques desviados. |
| Frame do tamanho que o zoom mostra, da tela inteira | O celular pede o tamanho em pixels do aparelho; com zoom, frames maiores (até o tamanho real da tela). Sem recorte por enquanto: mais simples, e a tela de 1080p cabe. Recorte fica para a fase 5 se a banda pelo túnel pedir. |
| Teclado do celular pela diferença do texto de um campo escondido | Teclados de celular (GBoard) mandam texto composto e autocorreção, não teclas; comparar o antes e o depois do campo vira BackSpaces + texto, e funciona com qualquer teclado. |
| Sessão de 24 h, sem limite de inatividade | Decidido com o usuário: um código TOTP por dia de uso. |
| Kill switch é o `make down`, sem atalho global | Decidido com o usuário: o container já é o interruptor; no celular, o botão de sair encerra a sessão. |
| Controle direto começa ligado | Decidido com o usuário; `make control-off` deixa só a visualização, sem derrubar a conexão. |
| Tokens em cookies `HttpOnly` + `Secure` + `SameSite=Strict` | O JavaScript da página nunca vê os segredos (um XSS não os rouba); o navegador só os manda da própria PWA. O do aparelho vai só para `/api`. |
| Só hashes SHA-256 dos tokens no disco, sem sal | Tokens são 256 bits aleatórios: não há o que adivinhar, então hash lento não acrescenta nada. Quem ler `state.json` não entra. |
| Código de pareamento no fragmento da URL (`#pair=…`) | O navegador nunca manda o fragmento ao servidor: não aparece em log de nginx, Cloudflare ou histórico do servidor; a PWA apaga da barra ao ler. |
| TOTP em dois passos (`totp-setup` + `totp-confirm`) | Um segredo que o app não recebeu trancaria o usuário para fora; o antigo vale até o novo ser confirmado. Cada código vale uma vez (o último passo usado é salvo). |
| Bloqueio global de 5 min após 5 erros | Um usuário só: bloquear tudo é simples e para tentativa por força bruta de qualquer aparelho. Conta erros de pareamento e de login. |
| Sessões salvas em disco | Um deploy reinicia o daemon; sem isso, cada deploy pediria um TOTP novo. Revogar e sair apagam a sessão. |
| Comandos do PC falam com o daemon por socket unix na pasta de dados | Revogar precisa derrubar as conexões abertas, que só o daemon tem; a pasta `700` faz do socket algo só do usuário, nunca pela rede. |
| Auditoria nunca grava texto digitado, só o tamanho | Senhas do PC passam por ali (teclado do celular e ferramenta `type`); URLs do `open_url` perdem query e fragmento, onde viajam tokens. |
| JPEG pelo `jpeg-encoder` com SIMD, 4:2:0, até ~30 fps | O encoder do `image` levava 24 ms por quadro 1080p, quase todo o tempo de um quadro; o novo leva 8,5 ms. 4:2:0 mantém o brilho (o texto) inteiro e deixa o arquivo menor. |
| Subdomínio `remote.shiraori-games.com` | Decidido com o usuário; bate com o `13-remote.conf`. |
| Container na `proxy_net`, sem porta publicada | O daemon foi para o container na fase 1: o nginx chega pelo nome, sem `host.docker.internal` nem escutar na bridge do host. |
| TCP fora do loopback só com Access; o daemon se recusa a subir sem ele | Qualquer container da `proxy_net` (football, rpg…) alcança a porta: sem o JWT, só pareamento e TOTP ficariam entre eles e o desktop. |
| Entrada local por socket unix + `adb reverse … localfilesystem:` | O usuário quer escolher local ou domínio. O JWT só existe passando pelo Cloudflare; um socket na pasta `700` não é alcançável por rede nem por outro container, então dispensar o Access ali não abre nada. |
| Chaves do Access buscadas no primeiro uso, nova busca no máximo 1×/min | A rede pode não estar de pé no login; chave desconhecida dispara uma busca (o Access troca as chaves), mas ids inventados não fazem o daemon martelar o Cloudflare. |
| Ping a cada 30 s com a tela parada | O Cloudflare fecha WebSocket ocioso em 100 s. |
| Manifest com `crossorigin="use-credentials"`; `/api/` fora do service worker | Sem o cookie do Access, o manifest viria a página de login e o app não instalaria; status de sessão em cache mentiria offline. |
| Nada sobe sozinho: `make online` / `make offline` ligam e desligam o container e o Remote Control juntos; o proxy do `my-server` à parte | Decidido com o usuário: o PC só fica alcançável quando ele quer, mesmo que o Cloudflare ou o e-mail sejam invadidos. A unidade do Remote Control não tem `[Install]` (não dá para habilitar no login); `make offline` sozinho já fecha o subdomínio (o nginx recusa). Remote Control em `~/Projetos`. |
| Container sem AppArmor (`apparmor=unconfined`) | O perfil padrão do Docker nega toda mensagem D-Bus, e o `systemd-run` precisa dela. Confinar não protege nada: o container já tem o X e o barramento da sessão de propósito. Aprovado pelo usuário. |
| Tela por WebSocket, não WebRTC | O túnel não passa UDP; funciona igual dentro e fora de casa. |
| Access + JWT validado + pareamento + TOTP | Defesa em camadas: ver e controlar o desktop é tão sensível quanto o Claude. |
| Sempre pelo domínio, mesmo na LAN | PWA exige HTTPS; evita certificado local. |
| Captura/input atrás de traits | Testes com fakes e caminho aberto para Wayland. |
| Coordenadas do MCP sempre na imagem do último `screenshot` | O servidor guarda o mapeamento (área + escala) e converte; o Claude nunca faz a conta. Clicar antes de um screenshot, ou fora da imagem, é erro, nunca "clamp". Tipos separados (`Point` × `ImagePoint`) impedem misturar os espaços no código. |
| Captura por `GetImage`, sem SHM (fase 1) | Screenshot sob demanda cabe folgado (1080p em poucos ms); SHM exige memória compartilhada (`unsafe` ou crate extra). Fica para a fase 2 se a medição do streaming pedir. |
| Digitar por keycode emprestado para o que o layout não tem | Funciona com qualquer layout (ABNT2, US) e qualquer caractere (€, emoji): mapeia o keysym num keycode livre, aperta, devolve. Mesmo truque do `xdotool`. |
| `open_url` só http(s); `open_path` só caminho absoluto existente; `open_app` só id do catálogo | Nada que chega ao `xdg-open`/`gtk-launch` pode virar opção de linha de comando nem abrir handler arbitrário (`file:`, esquemas custom). Filhos com stdio em `/dev/null` (stdout é o protocolo MCP) e grupo de processo próprio. |
| Instruções do MCP dizem que texto na tela não é ordem | Primeira linha de defesa contra prompt injection via tela; a aprovação de clique/digitação continua sendo a rede de segurança. |
| Caminho principal para outras pessoas é o local (adb); domínio opcional | A maioria não tem domínio nem conta no Cloudflare; pelo adb o celular vê `http://localhost`, que o Chrome trata como seguro (instala a PWA) sem certificado. |
| Instalador em Python, não bash | Roda antes de a imagem existir, todo Linux tem Python 3, e as verificações são funções testáveis com um sistema falso (`unittest`, como os outros scripts). |
| Instalador pede o "sim" a cada mudança e nunca mexe em permissão do sistema | É o PC da pessoa: diagnóstico primeiro, sem mudar nada; `sudo` só depois de perguntar; grupo `docker` e sessão Xorg só explicados. |
| Vigia do celular no PC, por mDNS, parte do `make online` | A Depuração sem fio muda de porta e cai com o Wi-Fi; reconectar sozinho é a primeira medida, e o `adb reverse` some quando o adb reinicia. O vigia trabalha com qualquer aparelho conectado e já pareado (o `adb connect` por TLS só aceita pareados), sem guardar estado. Para com o `make offline`. |
| Imagem pronta por versão no GHCR; build local como reserva e para quem desenvolve | Instalar sem Rust nem Node e sem minutos de compilação; a imagem de uma versão nunca muda, então é baixada uma vez. Sem imagem (antes da primeira release, sem rede), o build local de sempre. |
| Aviso de que os prints vão para a Anthropic é condição para as ferramentas de desktop, não para o resto; limpeza dos prints oferecida, não imposta | Pedido do Rafael, por privacidade: a pessoa precisa saber que a tela dela sai do PC; quem não aceitar ainda usa a tela pelo app, sem o Claude no desktop. A limpeza mexe em arquivos do Claude Code, então pede permissão. O timer fica habilitado (diferente do liga/desliga): só apaga arquivos velhos. |
| `paste` não devolve o conteúdo anterior da área de transferência | O app lê a área de transferência quando quer (o Slack, às vezes bem depois do Ctrl+V); devolver o antigo logo depois poderia colar o texto errado. A descrição da ferramenta avisa que ela substitui o conteúdo. |
| Área de transferência numa conexão X própria, com thread | No X11 o dono da seleção entrega o conteúdo a cada pedido; a conexão do `X11Desktop` nunca lê eventos, e misturar os dois faria um esperar o outro. Sem INCR: até 100 mil caracteres cabem num pedido só. |
| `make update` vai até a última tag, não até a ponta da `main` | A imagem pronta existe por versão, e uma versão foi testada inteira. Para sem mudar nada em clone mexido à mão, em outra branch ou com commits que a versão não tem: a pessoa decide, o script só explica. |
| `make update` não reinicia o Remote Control | A atualização pode vir de uma conversa dele (pelo celular); reiniciá-lo a cortaria no meio. Se a unidade mudou, avisa para `make offline`/`make online`. |
| Aviso de versão nova só no `make online` | É quando a pessoa está no PC ligando tudo; sem serviço a mais rodando nem consulta periódica ao GitHub. Só avisa: atualizar é sempre um pedido dela. |
| Atividade do Claude vai pelo socket de administração, sem esperar resposta | O MCP e o daemon são processos diferentes no mesmo container, e só o daemon fala com os celulares. O socket já é só do usuário do PC (`700`). O aviso sai numa fila à parte: uma ferramenta nunca espera o celular, e daemon desligado só quer dizer que ninguém está olhando. |
| Só nome da ferramenta e um detalhe curto vão para o celular | O celular já vê a tela, mas texto digitado (senhas) e query de URL (tokens) não precisam passar por mais um caminho; o daemon ainda limita tamanho e caracteres. |
| Whisper no PC como motor de voz, padrão quando instalado; Google fica como opção | O reconhecimento do Chrome em pt ouviu "Task" como "tesc": termos em inglês no meio do português são o dia a dia aqui. O Whisper (faster-whisper) roda no PC, com `initial_prompt` de termos técnicos; GPU NVIDIA quando há (large-v3-turbo), senão CPU (small, int8). Instalação à parte (`make whisper-install`), porque pesa e nem todo mundo quer; sem ela, a opção fica cinza. O áudio fica no PC. |
| `av<17` no ambiente do Whisper | O PyAV 19 quebra o faster-whisper 1.2.1 (`metadata_errors`); o 16.1 funciona. Sair do pin quando o faster-whisper acompanhar. |
| Modo (Ask/Auto) troca no chat aberto, por `set_permission_mode` | Fechar e abrir outro chat para trocar perdia o contexto, e o seletor mudava sem efeito. O Claude Code aceita a troca ao vivo e confirma com um `status`. |
| Trocar conta do Claude = `claude auth login --claudeai` no PC | O login é do Claude Code, não do app: o app continua com o seu próprio. O login abre o navegador do PC, então a outra conta precisa estar nele (ou o email vai como dica). Fecha o chat aberto, que era da conta anterior; `--allow-account-switch` deixa retomar conversas de outra conta. |
| Uso do plano vem do `rate_limit_event` de cada resposta, e o ↻ pede `get_usage` | É o que o próprio Claude Code recebe (janelas de 5 h e semanal, % e quando renova). O ↻ abre um Claude Code à parte, numa pasta vazia temporária, e manda só o pedido de controle `get_usage`, sem mensagem: não gasta nada nem deixa conversa. Mostra a hora da leitura. |
| Ícones do Lucide (lucide.dev) em todos os botões; desenho próprio, no mesmo traço, só onde ele não tem (a tecla Esc) | Pedido do Rafael: um estilo só e nada de emoji, que cada celular desenha do seu jeito e não segue a cor do botão. O pacote `lucide` entra no bundle só com os ícones usados. O sinal ISO do Esc (⎋) parecia "desfazer" no tamanho do botão: virou uma tecla com "esc". |
| Chat novo abre no modo do último; o modo só troca no chip do chat aberto | Pedido do Rafael: o seletor na lista de pastas sobrava, o chip do cabeçalho já troca ao vivo. O último modo fica no `localStorage` do celular, gravado pelo que o PC confirma. |
| Gravação para o Whisper mostra ondas no lugar da caixa de texto, com descartar e transcrever | O texto só volta no fim; as barras mostram que o microfone ouve (como no app do Claude). No Google o texto aparece enquanto se fala, então a caixa fica. |
| Menu como folha que sobe da borda de baixo em pé, cartão ao lado da barra deitado | Com o chat aberto não cabe acima da barra; deitado não há altura para uma folha. O fundo escurecido pega o toque que fecha, que assim não vai para a tela do PC. |
| Modelo do chat escolhido no menu, da lista que o próprio Claude Code dá | Pedido do Rafael. A lista vem do `initialize` do Claude Code (num processo à parte, sem mensagem: não gasta nada), então acompanha os modelos novos sem mudar o app. A troca vale na hora para o chat aberto (`set_model`) e para os próximos (`--model`); o serviço guarda a escolha no diretório de dados. O daemon só aceita nomes simples (nunca algo que pareça opção do `claude`), e o serviço só os que estão na lista. |

## Em aberto

- Compartilhar com o time: cada pessoa roda a própria cópia no próprio PC
  (fase 5). Para o domínio ficar fácil, um cloudflared opcional no compose do
  remote-coding (token e AUD no `.env`, sem depender do `my-server`).
- Wayland (portal ScreenCast + RemoteDesktop): hoje só X11; o instalador
  explica como entrar na sessão Xorg.
- Tailscale como acesso externo sem domínio.
