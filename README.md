# Wisper — ditado por voz com IA para Windows (Rust)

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

- **Atalho global**, inclusive só com modificadores:
  - Ctrl+Win segurado = *push-to-talk*;
  - toque rápido ou Espaço = **mãos-livres**;
  - Esc cancela.
  - O Win é "mascarado" para não abrir o Menu Iniciar. É possível gravar qualquer combinação, como Alt Direito sozinho.
- **Modo comando** (Ctrl+Win+Alt): selecione um texto e diga "deixe mais formal", "traduza para inglês", "responda que aceito"… O resultado substitui a seleção.
- **Contexto da tela** via UI Automation: app, título da janela, texto antes/depois do cursor e seleção. Campos de senha são ignorados e o recurso pode ser desligado.
- **Estilos por app**: Slack casual, Outlook formal, VS Code técnico… As regras são editáveis.
- **Dicionário pessoal** (nomes e jargões) e **atalhos de texto** (frase-gatilho → texto completo).
- **Inserção** por colagem, preservando a área de transferência original (todos os formatos) e fora do histórico Win+V, ou por digitação Unicode.
- **Histórico local** (SQLite) com busca, transcrição original e estatísticas: palavras, ppm e tempo economizado. Também dá para **reprocessar a última gravação**.
- **Barra flutuante** que nunca rouba o foco. Mostra a onda da voz, o modo mãos-livres (cadeado), o modo comando, o processamento e o resultado.
- Ícone na bandeja, inicia com o Windows (minimizado) e instância única. Abrir de novo traz a janela.
- **Temas claro, escuro ou do sistema.**

## Provedores de IA ("logar com a IA que você assina")

São duas etapas independentes, configuradas em **Contas e IA**:

| Etapa | Provedores |
|---|---|
| Voz → texto | OpenAI (`gpt-4o-transcribe`, `whisper-1`), Groq (Whisper), Google Gemini, servidor local compatível com OpenAI (faster-whisper-server, LocalAI, whisper.cpp) |
| Texto → texto final | Anthropic Claude, OpenAI, Google Gemini, Groq, Ollama (local), servidor compatível (LM Studio, OpenRouter…), ou nenhum |

Com Gemini nas duas etapas, o áudio é transcrito e formatado **numa única chamada**.

Sobre usar a *assinatura* (e não uma chave de API):
- **ChatGPT Plus/Pro**: a OpenAI oferece "Sign in with ChatGPT / Use your ChatGPT plan" para apps parceiros. O botão já está na interface, desativado. Falta o cadastro do app na OpenAI e a implementação do OAuth.
- **Claude Pro/Max e Google AI Pro**: os termos atuais da Anthropic e do Google **não permitem** que apps de terceiros usem a assinatura. O caminho é a chave de API (o Google AI Studio tem nível gratuito).

As chaves são cifradas com **DPAPI** (vinculadas ao seu usuário do Windows) e ficam só em `%APPDATA%\Wisper\settings.json`.

## Como compilar e usar

Requisitos: Rust estável (MSVC) e Windows 10/11.

```powershell
cd D:\Projetos\Wisper\app
cargo build --release
.\target\release\wisper.exe
```

1. Na primeira execução abre **Contas e IA**. Escolha os provedores, cole as chaves e use **Testar**.
2. Clique em qualquer campo de texto (e-mail, chat, editor), segure **Ctrl+Win**, fale e solte.

## Arquitetura

```
main.rs        instância única, bandeja, inicialização
engine.rs      máquina de estados: Ocioso → Gravando → Processando → Inserção
hotkey.rs      hook WH_KEYBOARD_LL em thread própria (mascara o Win, ignora o AltGr "fantasma")
audio.rs       cpal/WASAPI → mono → 16 kHz PCM16/WAV; thread dedicada com timeout e auto-recuperação
context.rs     app/título via Win32 + texto ao redor/seleção via UI Automation (COM)
providers.rs   OpenAI/Groq/compatíveis (multipart + chat), Gemini (multimodal), Claude (Messages API)
prompts.rs     prompts próprios de limpeza de ditado e de modo comando
insert.rs      snapshot do clipboard (todos os formatos HGLOBAL) → Ctrl+V via SendInput → restauração
overlay.rs     barra flutuante: janela em camadas, WS_EX_NOACTIVATE, renderizada por SDF (gfx.rs)
history.rs     SQLite (rusqlite, bundled)
settings.rs    configurações JSON + segredos DPAPI (keys.rs)
ui/            janela principal (egui): tema, componentes e páginas
selftest.rs    autotestes de desenvolvimento
```

### O que veio da engenharia reversa (e o que fizemos diferente)

| Aprendizado (Typeless / Wispr Flow) | No Wisper |
|---|---|
| Hook de teclado fora da thread de UI (processo filho / helper nativo) | Thread dedicada com loop de mensagens próprio |
| Ctrl+Win com o Win mascarado; toque = mãos-livres | Igual, mais Espaço para travar e Esc para cancelar |
| Áudio 16 kHz mono, sem AEC/NS/AGC | Igual (WAV PCM16; Opus fica no roteiro) |
| Duas etapas: ASR → LLM de formatação | Igual, mas com **qualquer** provedor, inclusive local |
| Contexto via UI Automation, campos de senha ignorados | Igual, com chave para desligar |
| Clipboard + Ctrl+V + restauração | Restaura **todos** os formatos e não polui o histórico Win+V |
| Estilos por categoria de app | Regras editáveis por app/título |
| Pontos fracos: tudo na nuvem deles, segredos embutidos, SQLite em texto puro, IPC genérico | Sem servidor próprio, chaves do usuário cifradas com DPAPI, tudo local |

## Testes

```powershell
cargo test                                   # unidades: hotkeys, snippets, espaçamento
.\target\debug\wisper.exe --selftest keys mic overlay
python tools\mock_ai.py                     # servidor de IA simulado (outro terminal)
.\target\debug\wisper.exe --selftest providers
.\target\debug\wisper.exe --selftest-engine  # ponta a ponta (use WISPER_DATA_DIR e WISPER_TEST_TONE=1)
```

A verificação de ponta a ponta já executada passou nestes pontos:
- **Hook real com Ctrl+Win simulado** (`tools/simkeys.ps1`, aceito só em builds de debug): segurar e mãos-livres funcionam, e o Menu Iniciar não abre.
- **Pipeline completo** (gravação → ASR → LLM → atalhos de texto → inserção) numa caixa de texto real.
- **Clipboard** preservado após a colagem.
- **Contexto** lido via UI Automation.
- **Modo comando** substituindo a seleção.
- **Mensagens de erro** reais de OpenAI, Claude e Gemini para chaves inválidas.

Para outra pasta de dados, defina `WISPER_DATA_DIR`. Em debug, `WISPER_TEST_TONE=1` troca o áudio por um tom sintético.

## Limitações conhecidas e próximos passos

- **Envio de áudio por *streaming* durante a fala** (WebSocket/Realtime da OpenAI, Gemini Live), para resposta quase instantânea ao soltar a tecla, como os dois apps fazem. Hoje o envio acontece ao soltar.
- **Compressão Opus** (cerca de 10x menos banda que WAV).
- **"Entrar com ChatGPT"** (OAuth com PKCE e retorno pelo protocolo `wisper://`).
- **Aprender com as correções**: observar o campo após colar e sugerir palavras para o dicionário.
- **Fallback entre provedores**: se um passar do tempo limite, tentar outro, em "corrida".
- **Esc durante o processamento**: hoje não interrompe; só cancela a gravação.
- **Interface**: só em português; sons de início e fim e um instalador (MSI/MSIX) ainda não existem.
- **Prompts**: os de formatação foram escritos do zero e não foram testados contra modelos reais (só contra o servidor simulado).
