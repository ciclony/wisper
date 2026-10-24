# Wisper — ditado por voz com IA para Windows e Linux (Rust)

Segure **Ctrl + Win**, fale e solte. O Wisper grava, transcreve, limpa o texto com IA
(remove "é…", "tipo", aplica autocorreções, pontua, adapta o tom ao app) e insere o
resultado onde está o cursor, em qualquer programa.

Feito 100% em **Rust**, sem Electron:
- interface com egui/eframe (GPU);
- barra flutuante em Win32 nativo;
- executável único de ~15 MB.

| Tema escuro | Tema claro |
|---|---|
| ![Início escuro](docs/screenshots/inicio-escuro.png) | ![Início claro](docs/screenshots/inicio-claro.png) |
| ![Contas e IA](docs/screenshots/contas-ia.png) | ![Configurações](docs/screenshots/configuracoes-claro.png) |

## Recursos

- **IA local, offline e grátis**: Whisper (whisper.cpp) + Gemma 4 (llama.cpp) na sua GPU, baixados e configurados com um clique. Menos de 1 s por ditado numa GPU moderna.
- **Entrar com ChatGPT**: use o plano Plus/Pro para formatar e no modo comando, sem chave de API.
- **Transcrição enquanto você fala**: o áudio vai para a IA durante a fala (Gemini Live, OpenAI Realtime ou trechos a cada pausa), e o texto fica pronto menos de meio segundo depois de soltar a tecla.
- **Compressão Opus**: o áudio enviado à nuvem é ~12x menor que em WAV.
- **Atalho global**, inclusive só com modificadores:
  - Ctrl+Win segurado = *push-to-talk*;
  - toque rápido ou Espaço = **mãos-livres**;
  - Esc cancela.
  - O Win é "mascarado" para não abrir o Menu Iniciar. Dá para gravar outra combinação (ex.: Alt Direito sozinho); teclas comuns sozinhas e atalhos repetidos são recusados.
- **Modo comando** (Ctrl+Win+Alt): selecione um texto e diga "deixe mais formal", "traduza para inglês", "responda que aceito"… O resultado substitui a seleção. Sem seleção, pedidos como "escreva um e-mail…" geram texto novo.
- **Contexto da tela** via UI Automation: app, título da janela, texto antes/depois do cursor e seleção. Campos de senha são ignorados e o recurso pode ser desligado.
- **Estilos por app**: Slack casual, Outlook formal, VS Code técnico… As regras são editáveis.
- **Dicionário pessoal** (nomes e jargões) e **atalhos de texto** (frase-gatilho → texto completo).
- **Aprende com as suas correções**: depois de um ditado, relê o campo por até 1 minuto (UI Automation, sem simular teclas). Se você trocar uma palavra por outra parecida ("cubernetes" → "Kubernetes", "livia" → "Lívia"), ela entra sozinha no Dicionário e a barra flutuante avisa ("Adicionado ao dicionário: Kubernetes"). Se você remover a palavra, ela não é aprendida de novo. Reescritas, pontuação e texto novo são ignorados; o texto lido não é salvo nem enviado (desligável em **Configurações → Privacidade**).
- **Reuniões**: grava o seu microfone e o som do computador separados, sem bot na chamada, então funciona com Teams, Zoom, Meet ou qualquer app. O som das caixas é tirado do microfone por cancelamento de eco (AEC3 do WebRTC, em Rust). Um detector de voz (earshot) corta o áudio em trechos de 12–30 s nas pausas e ignora silêncio e ruído. Cada trecho é transcrito com o mesmo provedor do ditado e com o texto anterior como contexto; frases que o Whisper inventa em ruído ("Legendas pela comunidade Amara.org") são descartadas. **Quem fala** é identificado pela voz: impressão de voz CAM++ via sherpa-onnx, no processador, com modelo de 27 MB baixado na primeira reunião. Os nomes vêm das vozes conhecidas ou do contexto ("aqui é a Ana"); um nome corrigido na tela fica guardado para as próximas reuniões. Ao parar, a IA pode revisar o texto (opcional) e gera título, resumo, decisões, próximos passos com responsável e prazo e perguntas em aberto. Com o Whisper local dá para usar um modelo maior só nas reuniões. Cada reunião vira um Markdown em `%APPDATA%\Wisper\meetings`, salvo a cada trecho.
  - **Ctrl+Win+M** (configurável) inicia e para a gravação de qualquer lugar.
  - Quando Teams, Zoom, Meet (no navegador), Webex ou Slack começam a usar o microfone, um aviso lembra do atalho. A detecção lê o registro de privacidade do Windows (o mesmo do ícone do microfone na bandeja); nada é gravado sem você pedir.
  - Quando o corte de um trecho cai no meio da fala (30 s sem pausa), o trecho seguinte repete o último 1 s e as palavras repetidas saem do texto, para nenhuma palavra ficar cortada.
  - Busca no texto de todas as reuniões salvas.
- **Inserção** por colagem, preservando a área de transferência original (todos os formatos) e fora do histórico Win+V, ou por digitação Unicode.
- **Histórico local** (SQLite) com busca, transcrição original e estatísticas: palavras, ppm e tempo economizado. Também dá para **reprocessar a última gravação**.
- **Barra flutuante** que nunca rouba o foco. Mostra a onda da voz, o modo mãos-livres (cadeado), o modo comando, o processamento e o resultado.
- Ícone na bandeja, inicia com o Windows (minimizado) e instância única. Abrir de novo traz a janela.
- **Temas claro, escuro ou do sistema.**

## IA local: offline, grátis e privada

Em **Contas e IA → IA local** o Wisper baixa e roda tudo no seu computador:

| Etapa | Motor | Modelos (Hugging Face) |
|---|---|---|
| Voz → texto | [whisper.cpp](https://github.com/ggml-org/whisper.cpp): build CUDA em placas NVIDIA; build Vulkan (embutido no app, compilado por `.github/workflows/whisper-vulkan.yml`) em AMD e Intel; CPU sem placa de vídeo. Na RTX 5070 Ti o Vulkan transcreveu 9 s de áudio em 0,21 s (17 s no processador) | Whisper Base, Small, **Large v3 Turbo**, Large v3 |
| Texto → texto final | [llama.cpp](https://github.com/ggml-org/llama.cpp): build Vulkan (NVIDIA/AMD/Intel, cai para CPU sem GPU) | Gemma 4 E2B, E4B, **12B** |

- O app detecta a placa de vídeo e indica os modelos recomendados. **"Configurar tudo automaticamente"** baixa e ativa tudo com um clique.
- Os binários oficiais da ggml-org e os modelos ficam em `%LOCALAPPDATA%\Wisper\local`.
- O Wisper sobe `whisper-server` e `llama-server` como processos filhos, sem janela e presos a um *Job Object* (morrem junto com o app), e conversa com eles por HTTP em `127.0.0.1`.
- Os modelos ficam carregados na GPU entre um ditado e outro, com aquecimento na carga, para o 1º ditado não pagar a compilação de shaders.
- Por que whisper.cpp e não llama.cpp para a voz: o llama.cpp não suporta a arquitetura do Whisper. O whisper.cpp é o projeto irmão, da mesma equipe e com o mesmo motor (ggml).

Medido numa RTX 5070 Ti (16 GB), com 16 s de fala em português:

| Configuração | Tempo total (voz → texto final) |
|---|---|
| Whisper Turbo (CUDA) + Gemma 4 12B (Vulkan) | **0,5–0,8 s** |
| Whisper Turbo (CUDA) + Gemma 4 E4B, raciocínio curto | ~2 s |
| Gemini Flash-Lite (nuvem, chamada única) | ~1,7–2,3 s |
| Gemini Flash (nuvem, raciocínio "low") | ~5 s |
| Whisper Turbo no processador (sem GPU), só transcrição | ~14 s |

## Transcrição durante a fala e compressão

Como nos dois apps analisados, o áudio sai do computador **enquanto você fala**, e não só ao soltar a tecla. O Wisper escolhe o caminho pelo provedor de voz:

| Provedor de voz | Como o áudio vai | O que sobra ao soltar a tecla |
|---|---|---|
| Google Gemini | WebSocket do **Gemini Live** com o modelo `gemini-3.5-transcribe-live` (PCM 16 kHz em blocos de 100 ms, modo SMART, dicionário como vocabulário) | ~0,45 s até o texto transcrito |
| OpenAI | WebSocket do **Realtime** em sessão de transcrição (`gpt-live-transcribe`, PCM 24 kHz) | a transcrição do último bloco |
| Whisper local, Groq, servidor compatível | **Trechos nas pausas**: um detector de voz corta o áudio em pausas de 0,5 s (trechos de 6 a 25 s), e cada trecho é transcrito enquanto você continua falando | só o último trecho |

- Se o streaming falhar (rede, cota, servidor), o ditado não se perde: o app transcreve a gravação completa do jeito normal.
- **Reserva para servidor atrasado** (Gemini Live, OpenAI Realtime): se o texto final não chega em 1,5 s depois de soltar a tecla, a gravação inteira passa a ser transcrita em paralelo e vale o que chegar primeiro. Antes o app esperava até 5 s antes de tentar de novo.
- Trechos sem voz não são enviados, o que evita que o Whisper "invente" texto no silêncio.
- **Opus**: nos envios de arquivo para a nuvem (OpenAI, Groq e Gemini), o áudio vai em Ogg Opus a 24 kbit/s. A [libopus](https://opus-codec.org) 1.5.2 oficial está em `third_party/opus` e é compilada pelo `build.rs` com o compilador C do próprio Rust, sem CMake, com as rotinas SSE4.1/AVX2 escolhidas em tempo de execução conforme o processador (~3 ms por segundo de áudio). Se o servidor recusar o formato, o app reenvia em WAV. A IA local sempre recebe o áudio original.
- As opções ficam em **Configurações → Voz e idioma** e vêm ligadas.
- **Texto na tela durante a fala**: a barra flutuante mostra, num balão acima dela, o fim do que já foi reconhecido (texto provisório do Gemini Live ou trechos já transcritos). Com o Whisper local, o trecho em andamento também é transcrito a cada ~1 s só para essa prévia (rápido e sem custo na GPU); o texto que vale continua sendo o do trecho inteiro.

### Formatação mais rápida

A etapa que mais pesava depois do streaming era a IA de formatação. Agora:

- **Formatação durante a fala** (Whisper local, Groq, servidor compatível): cada grupo de trechos (≥ 20 palavras, terminando em fim de frase) já passa pela IA enquanto você continua falando. Se o trecho seguinte começar corrigindo o anterior ("não, quer dizer…", "na verdade…"), os dois são refeitos juntos. Ao soltar a tecla só falta o último grupo. Qualquer problema (grupo com tamanho estranho, falha) volta para a formatação do ditado inteiro.
- **Raciocínio só quando ajuda** (Gemma E2B/E4B): o modelo só "pensa" quando há autocorreção ou enumeração no ditado e o texto tem até 80 palavras; no resto responde direto, cerca de 10 vezes mais rápido. Antes, o raciocínio esgotava o limite em textos longos e vazava para o texto (anotações em markdown) ou cortava parte do ditado; agora uma saída assim é refeita sem raciocínio e, em último caso, entra a transcrição limpa.
- **Formatação dispensada com o Gemini Live** (opção "Pular a formatação quando o texto já vem pronto"): no modo SMART o texto já chega pontuado, sem vícios e com as autocorreções aplicadas; nos testes saiu idêntico ao da IA de formatação. Os estilos formal, muito casual e técnico continuam passando pela IA.
- **Conexões reaproveitadas**: um único cliente HTTP mantém as conexões abertas entre ditados, e a conexão com o serviço de texto é aberta ao começar a gravar.
- **Sem créditos ou chave recusada**: a mensagem diz o que fazer (com o link de cobrança do serviço), e o app não tenta de novo com a gravação inteira, que falharia do mesmo jeito.

Medido na RTX 5070 Ti, com fala simulada em tempo real, contando a partir do momento em que a tecla é solta (texto final, já formatado):

| Configuração | Antes do streaming | Streaming | Agora |
|---|---|---|---|
| Gemini Live + Gemini Flash-Lite, 16 s | 2,2–3,8 s | 1,3–1,5 s | **0,5–0,6 s** (formatação dispensada) |
| Gemini Live + Gemini Flash-Lite, 69 s | — | 2,0 s | **0,85–0,95 s** |
| Whisper local + Gemma E2B, 16 s | — | 1,4 s | **0,2–0,3 s** |
| Whisper local + Gemma E2B, 69 s | — | 1,2 s | **0,00 s** (formatado durante a fala) |
| Whisper local + Gemma 12B, 69 s | 2,6 s (64 s) | 1,65–1,9 s (64 s) | **0,00 s** |
| Whisper local + Gemma 12B, 16 s com autocorreção | — | — | **0,39 s** |
| Whisper local + ChatGPT, 69 s | 4–5 s | — | **1,0 s** |
| Opus, 69 s de áudio | WAV 2.158 KB | 165 KB | 165 KB em **0,2 s** (SSE4.1/AVX2) |

**Avaliação da formatação** (`--selftest eval`, 17 casos difíceis em `tools/eval/casos.json`: autocorreções, "não" e "quer dizer" que não são correção, listas, vícios, gagueira, perguntas, pedidos que não devem ser executados, inglês e nomes próprios):

| Modelo de formatação | Casos certos | Tempo médio |
|---|---|---|
| Gemma 12B (local) | **17/17** | 0,73 s (0,3 s sem o primeiro, que carrega o modelo) |
| ChatGPT (gpt-6-luna) | **17/17** | 2,3 s |
| Gemini Flash-Lite | 16/16 (o 17.º bateu no limite por minuto do plano gratuito) | 0,71 s |
| Gemma E2B (local) | 12/17: não aplica autocorreções, não quebra "primeiro… segundo…" em lista, esquece o "?" | 0,64 s |

Nas 41 transcrições reais do histórico, a formatação com o Gemma E2B caiu de 1,5 s para **0,38 s** em média, sem as saídas quebradas que o raciocínio produzia em textos longos.

## Provedores de IA e contas

São duas etapas independentes, configuradas em **Contas e IA**:

| Etapa | Provedores |
|---|---|
| Voz → texto | **Whisper local**, Google Gemini, OpenAI (`gpt-4o-transcribe`, `whisper-1`), Groq (Whisper), servidor compatível com a API da OpenAI |
| Texto → texto final | **llama.cpp local**, **ChatGPT (sua assinatura)**, Anthropic Claude, OpenAI, Google Gemini, Groq, Ollama, servidor compatível, ou nenhum |

Com Gemini nas duas etapas e o streaming desligado, o áudio é transcrito e formatado **numa única chamada**. O app pede raciocínio "low" automaticamente aos modelos Flash 3.x.

### Entrar com ChatGPT (Plus/Pro)

Implementado segundo a [documentação oficial da OpenAI para apps locais/open-source](https://developers.openai.com/siwc/token-sharing-open-source):
- registro dinâmico (`dynamic_agent_client`, sem chave nem segredo);
- PKCE S256 e retorno do navegador em `http://127.0.0.1:1455/auth/callback`;
- validação do ID token (emissor, público, validade, nonce) e do escopo `chatgpt.tokens.use.direct`;
- *refresh token* rotativo, salvo cifrado assim que renovado, e revogação ao sair.

A inferência usa a API Responses com `store:false` e `stream:true`.

A OpenAI **não permite transcrição de áudio** pelo plano, então o ChatGPT é usado na etapa de formatação e no modo comando. **Whisper local + ChatGPT** = nenhuma chave de API.

**Claude Pro/Max e Google AI Pro**: os termos da Anthropic e do Google **não permitem** o uso da assinatura por outros apps. O caminho é a chave de API; o Google AI Studio tem nível gratuito, mas atenção: no modelo `gemini-flash-latest` são só ~20 pedidos por dia, por isso o padrão é o `gemini-flash-lite-latest`.

As chaves e os tokens são cifrados com **DPAPI** (vinculados ao seu usuário do Windows) e ficam só em `%APPDATA%\Wisper\settings.json`.

## Instalação

`tools\package.ps1` gera `dist\Wisper-Setup-<versão>.exe` (o próprio `wisper.exe`; com "setup" no nome ele vira instalador). Como no Discord e no Slack, não há assistente nem pedido de administrador:

- instala em `%LOCALAPPDATA%\Programs\Wisper`, cria o atalho no menu Iniciar, registra o app em **Configurações → Aplicativos instalados** (com versão, ícone e tamanho) e abre o Wisper;
- rodar uma versão nova do instalador **atualiza**: pede para o Wisper aberto fechar e, se o arquivo ainda estiver em uso, troca-o mesmo assim (o antigo é apagado na próxima abertura);
- **Desinstalar** (pelo Windows, ou `wisper.exe --uninstall`) pergunta se deve apagar também configurações, histórico e modelos baixados; `--uninstall --quiet` mantém os dados sem perguntar. `wisper.exe --install` instala sem abrir o app;
- o ícone e as informações de versão vão dentro do `.exe`, gerados pelo `build.rs` a partir do mesmo desenho do ícone da janela (sem `rc.exe`).

Sem assinatura digital, o Windows SmartScreen avisa "app não reconhecido" na primeira execução de quem baixar o instalador (**Mais informações → Executar assim mesmo**). Atualização automática ainda não existe: precisa de um endereço público para publicar as versões.

A cada push no `main`, o GitHub Actions (`.github/workflows/ci.yml`) roda os testes e gera o instalador, que fica disponível por 30 dias na aba **Actions** (artefato `Wisper-Setup`). A versão e o commit aparecem na página **Sobre** do app.

## Linux (Flatpak)

O mesmo app roda no Linux, empacotado como Flatpak (`packaging/flatpak/io.github.ciclony.Wisper.yml`). A cada push o GitHub Actions (`.github/workflows/linux.yml`) roda os testes no Ubuntu, renderiza as telas e gera o pacote (artefato `Wisper-Linux` na aba **Actions**). Para instalar:

```sh
flatpak install --user Wisper.flatpak
flatpak run io.github.ciclony.Wisper
```

O que muda em relação ao Windows (`src/linux/` tem a versão Linux de cada módulo ligado ao sistema):

| Recurso | No Linux |
|---|---|
| Atalhos globais | Portal **GlobalShortcuts** (KDE Plasma, GNOME 48+, Hyprland). O Wisper sugere Ctrl+Super+Espaço (ditar), Ctrl+Alt+Super+Espaço (comando) e Ctrl+Super+M (reunião); o sistema confirma na primeira vez e é lá que se alteram. Segurar para falar e o toque rápido funcionam; Espaço para travar e Esc para cancelar não (o portal não captura teclas avulsas). |
| Inserir o texto | Portal **RemoteDesktop**: na primeira vez o sistema pede permissão para controlar o teclado e a autorização fica salva. Colar (área de transferência + Ctrl+V, depois o conteúdo anterior volta) ou digitar caractere a caractere. Sem o portal, o texto fica na área de transferência. |
| Texto selecionado (modo comando) | Seleção primária do X11/Wayland. |
| Contexto da tela e aprender correções | Indisponíveis: o Wayland não expõe o app em foco nem o texto do campo a apps em sandbox. |
| Barra flutuante | Não existe: o estado aparece no ícone da bandeja (bolinha vermelha gravando, amarela processando) e os avisos viram notificações do sistema. No Wayland uma janela flutuante não fica no topo e poderia roubar o foco. |
| Bandeja | StatusNotifierItem (KDE; GNOME com a extensão AppIndicator, padrão no Ubuntu). Abrir o Wisper de novo pelo menu de apps traz a janela. |
| Chaves de API | Chaveiro do sistema (portal de segredos ou Secret Service). Sem chaveiro, ficam no arquivo de configuração com permissão só do usuário. |
| Som do computador (reuniões) | Monitor da saída padrão no PulseAudio/PipeWire. A detecção automática de chamadas é só do Windows. |
| IA local | `whisper-server` e `llama-server` vêm no pacote, compilados com Vulkan (NVIDIA, AMD, Intel; caem para o processador sem GPU). A placa é detectada pelo próprio llama.cpp. Os modelos são baixados como no Windows, para `~/.var/app/io.github.ciclony.Wisper/data/Wisper/local`. |
| Iniciar com o sistema | Portal Background. |
| Ícones | Phosphor (MIT), embutidos; a fonte de texto é a do sistema. |

## Como compilar e usar

Requisitos: Rust estável (MSVC) e Windows 10/11.

```powershell
cd D:\Projetos\Wisper\app
cargo build --release
.\target\release\wisper.exe
```

1. Na primeira execução abre **Contas e IA**. O caminho mais simples é **IA local → Configurar tudo automaticamente**. Ou entre com o ChatGPT, ou cole uma chave de API, e use **Testar**.
2. Clique em qualquer campo de texto (e-mail, chat, editor), segure **Ctrl+Win**, fale e solte.

## Arquitetura

```
main.rs        instância única, bandeja, inicialização
engine.rs      máquina de estados: Ocioso → Gravando → Processando → Inserção
hotkey.rs      hook WH_KEYBOARD_LL em thread própria (mascara o Win, ignora o AltGr "fantasma")
audio.rs       cpal/WASAPI → mono → 16 kHz PCM16/WAV; thread dedicada com timeout e auto-recuperação; leitura ao vivo
stream.rs      transcrição durante a fala: Gemini Live e OpenAI Realtime (WebSocket) ou trechos nas pausas
livefmt.rs     formatação durante a fala, grupo a grupo, refeita quando o trecho seguinte corrige o anterior
opus.rs        libopus (third_party/opus, compilada pelo build.rs) + empacotamento Ogg Opus
context.rs     app/título via Win32 + texto ao redor/seleção via UI Automation (COM)
providers.rs   OpenAI/Groq/compatíveis (multipart + chat), Gemini (multimodal), Claude (Messages API)
local.rs       IA local: catálogo, downloads com progresso, whisper-server/llama-server num Job Object
chatgpt.rs     Sign in with ChatGPT: registro dinâmico, PKCE, callback local, refresh, API Responses (SSE)
prompts.rs     prompts próprios de limpeza de ditado e de modo comando
textfix.rs     limpeza antes do modelo (sons esticados, "hum") e acabamento depois (maiúsculas, ponto final, sem ";")
insert.rs      snapshot do clipboard (todos os formatos HGLOBAL) → Ctrl+V via SendInput → restauração
overlay.rs     barra flutuante: janela em camadas, WS_EX_NOACTIVATE, renderizada por SDF (gfx.rs)
history.rs     SQLite (rusqlite, bundled)
settings.rs    configurações JSON + segredos DPAPI (keys.rs)
learn.rs       aprende com as correções: relê o campo após o ditado e compara palavra a palavra
install.rs     instalador por usuário (Wisper-Setup.exe), atualização e desinstalação
ui/            janela principal (egui): tema, componentes e páginas
selftest.rs    autotestes de desenvolvimento
```

### O que veio da engenharia reversa (e o que fizemos diferente)

| Aprendizado (Typeless / Wispr Flow) | No Wisper |
|---|---|
| Hook de teclado fora da thread de UI (processo filho / helper nativo) | Thread dedicada com loop de mensagens próprio |
| Ctrl+Win com o Win mascarado; toque = mãos-livres | Igual, mais Espaço para travar e Esc para cancelar |
| Áudio 16 kHz mono, sem AEC/NS/AGC, enviado durante a fala | Igual: PCM em tempo real por WebSocket ou trechos nas pausas; arquivos em Ogg Opus |
| Duas etapas: ASR → LLM de formatação | Igual, mas com **qualquer** provedor, inclusive local |
| Contexto via UI Automation, campos de senha ignorados | Igual, com chave para desligar |
| Clipboard + Ctrl+V + restauração | Restaura **todos** os formatos e não polui o histórico Win+V |
| Estilos por categoria de app | Regras editáveis por app/título |
| Pontos fracos: tudo na nuvem deles, segredos embutidos, SQLite em texto puro, IPC genérico | Sem servidor próprio, chaves do usuário cifradas com DPAPI, tudo local |

## Testes

```powershell
cargo test                                            # unidades: atalhos, snippets, espaçamento, acabamento do texto, Opus, reamostragem, detector de voz
cargo test screenshots -- --ignored                  # Configurações e barra flutuante (claro/escuro) fora da tela em target\screenshots, checagem de acessibilidade e cliques nos interruptores (com dados temporários)
.\target\debug\wisper.exe --selftest keys mic overlay
.\target\debug\wisper.exe --selftest local            # sobe whisper-server + llama-server na GPU
.\target\debug\wisper.exe --selftest real asr=Local llm=Local tools\audio\ditado.wav tools\audio\lista.wav tools\audio\comando.wav
.\target\debug\wisper.exe --selftest real tools\audio\ditado.wav   # com os provedores/chaves configurados (fala simulada em tempo real; "nostream", "wav", "nolivefmt" e "noprewarm" desligam streaming, Opus, formatação durante a fala e conexão antecipada; "localllm=gemma-4-12b" troca o modelo local)
.\target\debug\wisper.exe --selftest realtime-mock    # cliente do OpenAI Realtime contra um servidor simulado
$env:WISPER_WS_TRACE=1; .\target\debug\wisper.exe --selftest real asr=OpenAI tools\audio\ditado.wav  # mostra os tipos de evento do WebSocket (só build de debug)
.\target\debug\wisper.exe --selftest opus tools\audio\ditado.wav  # tamanho e tempo da compressão
.\target\debug\wisper.exe --selftest live-lab model=gemini-3.5-transcribe-live tools\audio\ditado.wav  # mensagens cruas do Gemini Live
.\target\debug\wisper.exe --selftest chatgpt-flow     # callback OAuth simulado (use WISPER_NO_BROWSER=1)
.\target\debug\wisper.exe --selftest history n=20 out=replay.txt   # refaz a formatação das últimas transcrições reais ("think=on|off" força o raciocínio do modelo local)
.\target\debug\wisper.exe --selftest chatgpt-lab      # latência do ChatGPT por nível de raciocínio
.\target\release\wisper.exe --selftest eval localllm=gemma-4-12b   # avaliação da formatação (aceita llm=, llmmodel=, localllm=, think=on|off, casos=arquivo.json)
.\target\debug\wisper.exe --selftest install          # instala, atualiza e desinstala numa pasta e chave de teste
.\target\debug\wisper.exe --selftest autostart mic-each hook
```

- `tools/audio/` tem frases de teste em português geradas pela voz do Windows (`gen.ps1`; `longo.ps1` gera um ditado de ~70 s com pausas e uma autocorreção logo depois de uma pausa). Elas cobrem vícios de fala, autocorreção, lista, comando e "escreva um e-mail".
- Para a interface: `tools/simkeys.ps1` (teclas marcadas, aceitas pelo hook só em debug), `tools/textbox.ps1`, `tools/shot.ps1` e `tools/mock_ai.py`.
- Variáveis de debug:
  - `WISPER_DATA_DIR`: outra pasta de dados;
  - `WISPER_TEST_AUDIO=arquivo.wav`: injeta a fala em tempo real, sem abrir o microfone;
  - `WISPER_TEST_TONE=1`: injeta um tom sintético;
  - `WISPER_NO_BROWSER=1`: não abre o navegador no login;
  - `WISPER_INSTALL_TEST_ROOT=pasta`: o instalador usa essa pasta e a chave `Uninstall\WisperTest`, não fecha o Wisper aberto e não abre o app (vale também no release).

Verificado de ponta a ponta no app real:
- Ditado e modo comando com a IA local, inserindo em outra janela.
- Hook com a janela do Wisper em foco.
- Troca de atalho: válido, inválido, Esc e duplicado.
- Downloads com ativação automática.
- Modo CPU.
- Gemini real.
- Streaming com o Gemini Live: atalho segurado, fala injetada em tempo real e texto colado ~1 s depois de soltar a tecla.
- OAuth do ChatGPT até a troca de código.
- Iniciar com o Windows.
- Atalhos de texto.
- Reprocessar a última gravação.

## Limitações conhecidas e próximos passos

- **OpenAI Realtime**: o servidor real aceitou a conexão, a chave e a configuração da sessão (taxa, modelo e vocabulário são validados antes da cobrança), mas recusou transcrever porque a conta está sem créditos. Falta ver uma transcrição de volta.
- **Gemini Live às vezes se atrasa**: em 2 de cerca de 15 ditados de teste o servidor ficou para trás do tempo real. A transcrição de reserva começa 1,5 s depois de soltar a tecla; nesses casos o texto sai em ~2–3 s em vez de < 1 s.
- **Gemma E2B e autocorreções**: mesmo pensando, o modelo pequeno às vezes não aplica a autocorreção ("amanhã, quer dizer, sexta"). O Gemma 12B acerta e, com a formatação durante a fala, ficou rápido.
- **Esc durante o processamento**: hoje não interrompe; só cancela a gravação.
- **Interface**: só em português; sons de início e fim ainda não existem.
- **Linux**: compilado e testado só no CI (testes unitários, telas renderizadas fora da tela e o pacote Flatpak montado e conferido); não rodou num desktop Linux de verdade. Os portais de atalho e de inserção dependem do ambiente (GNOME antes do 48 não tem atalhos globais por portal). O pacote usa rede durante a compilação, então serve para distribuição própria, não para o Flathub.
- **Distribuição**: falta assinatura digital (certificado de assinatura de código) e atualização automática (endereço público para as versões).
- **Login com ChatGPT**: testado até a troca do código; o login final com uma conta real depende do usuário. A OpenAI descreve esse acesso como *preview* para apps open-source/locais.
- **Microfone**: se o serviço de áudio do Windows travar (visto com headsets sem fio), o app não congela e explica o problema, mas o ditado só volta depois de reconectar o dispositivo ou reiniciar o serviço "Áudio do Windows".
