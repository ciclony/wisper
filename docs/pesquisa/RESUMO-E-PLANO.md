# Engenharia reversa: Typeless 2.8.2 e Wispr Flow 1.6.1174, com resumo e plano para o nosso app

Ferramenta usada: **REA (Reverse Engineer Anything)**, `rea-agents@6.5.0`, que fez a extração dos ASARs e a análise estática da aplicação JavaScript/Electron. Como o REA não tinha um descompilador nativo configurado, as DLLs e o helper nativo foram analisados por tabelas de export/import e strings.

Relatórios detalhados, com evidências e grau de confiança:
- `reports/typeless-analise.md`
- `reports/wispr-flow-analise.md`

Artefatos: `analysis/` (ASARs extraídos, JSON de evidência do REA, código desofuscado em `deob/`, scripts e dumps de strings).

> Objetivo *clean-room*: este documento descreve **como funcionam** (arquitetura, fluxos, protocolos). Não reaproveite código, chaves embutidas, endpoints privados nem prompts deles. Implemente tudo do zero.

---

## 1. O que os dois têm em comum (o "padrão" de um app de ditado)

| Etapa | Typeless | Wispr Flow | Lição |
|---|---|---|---|
| Base | Electron + React, Vite, código ofuscado | Electron + React, webpack, Zustand sincronizado entre janelas | Electron funciona bem para isso |
| Atalho global | Hook `WH_KEYBOARD_LL` em DLL própria, num **processo filho** separado | Hook `SetWindowsHookExW` no **helper .NET NativeAOT** | O hook fica fora do processo principal da UI; reinicia se cair |
| Atalhos padrão | RightAlt (ditar, *tap* liga/desliga), RightAlt+Espaço (perguntar), RightAlt+RightShift (traduzir) | Ctrl+Win (*push-to-talk*), Ctrl+Win+Espaço (mãos livres), Ctrl+Win+Alt (modo comando) | Oferecer modos "segurar" e "alternar" |
| Captura de áudio | Renderer: `getUserMedia` + AudioWorklet, 16 kHz mono, AEC/NS/AGC **desligados** | Igual: PCM16, 16 kHz, mono, blocos de 40 ms, AEC/NS/AGC desligados | Captura bruta em 16 kHz mono; deixe o modelo lidar com o ruído |
| Codificação | Ogg/Opus 32 kbps em DLL nativa, estado preservado entre blocos de 3 s | PCM ou Opus via WebCodecs (*feature flag*) | Opus reduz banda cerca de 10x |
| Transporte | WebSocket `/ws/rt_voice_flow` com *streaming*; HTTP de fallback "corre" contra ele após cerca de 6 s | gRPC bidirecional (Init, Context, áudio, Commit); HTTP de fallback se o *heartbeat* passar de 4 s | **Streaming durante a fala** + *commit* ao soltar a tecla = resposta quase instantânea; fallback em corrida |
| Reconhecimento (ASR) + IA | 100% no servidor; nenhum fornecedor aparece no cliente (indícios de Gemini/Vertex no "Ask anything") | 100% no servidor: Whisper, Scribe, Voxtral, Qwen e modelo próprio; formatação com LLM ajustado; modo comando com Claude, GPT e Gemini via proxy | Duas etapas: **ASR → LLM de formatação** |
| Pós-processamento | Remover vícios de fala, pontuar, formatar, traduzir, "Ask anything" | O mesmo, mais *backtrack* ("na verdade, quis dizer…") e estilo por categoria de app | Tudo isso é **prompt de LLM**, fácil de replicar com qualquer IA |
| Contexto | UI Automation: app, título, URL, texto antes/depois do cursor, seleção e até 10 mil caracteres visíveis; *blacklist* remota | UI Automation: o mesmo, mais palavras na tela como vocabulário dinâmico; campos de senha ignorados | Contexto melhora muito a grafia de nomes e termos |
| Inserção do texto | Salva o clipboard, cola HTML/RTF/texto, envia Ctrl+V com `SendInput` e restaura o clipboard | Igual, com *delayed rendering* para confirmar a leitura; verifica UIPI e foco | Clipboard + Ctrl+V é o método universal; sempre restaurar o clipboard |
| Aprendizado | Observa o campo por 15 s após colar; correções vão para `/user/traits`, que alimenta o dicionário | O helper observa as edições, o cliente faz o diff e um LLM extrai palavras novas | Loop de "aprender com as correções" |
| Recursos | Histórico (SQLite/Drizzle), dicionário com importação CSV, estatísticas, mais de 60 idiomas | Histórico, dicionário, *snippets*, notas, reuniões, extensões, MCP e cerca de 230 *feature flags* | Começar pelo núcleo; o resto vem depois |
| Login | OAuth + PKCE no navegador, retorno pelo deep link `typeless://` | *Device-code* no navegador + deep link `wispr-flow://` | Deep link com protocolo próprio |

**Pontos fracos de ambos**, que podemos fazer melhor:
- Dependem 100% da nuvem e não têm modo offline.
- Expõem IPC genérico sem lista de canais permitidos.
- Embutem segredos no cliente.
- Guardam dados sensíveis em SQLite sem criptografia.

---

## 2. Requisito "logar com a IA que eu assino": o que é possível hoje (out/2026)

| Provedor | Usar a **assinatura** (Pro/Plus) num app próprio? | Caminho viável |
|---|---|---|
| **OpenAI / ChatGPT** | **Sim, oficialmente.** O "Sign in with ChatGPT" e o "Use your ChatGPT plan" (DevDay, set/2026) permitem que apps de terceiros consumam a cota do plano Plus/Pro, com limite semanal por app definido pelo usuário. Verificar o cadastro e a elegibilidade de desenvolvedor na documentação da OpenAI. | OAuth "Sign in with ChatGPT", ou chave de API |
| **Anthropic / Claude** | **Não.** Os termos proíbem usar tokens OAuth de contas Free/Pro/Max em produtos de terceiros, e houve bloqueio ativo em 2026. | **Chave de API** (console.anthropic.com). A API do Claude não transcreve áudio diretamente; use o Claude na **etapa de formatação** |
| **Google / Gemini** | **Não há caminho oficial.** Reutilizar o OAuth do Gemini CLI via proxy é relatado como banido, com suspensão de contas. | **Chave de API** do Google AI Studio (há nível gratuito): Gemini 3.5 Transcribe (arquivo) e `gemini-3.5-transcribe-live` (*streaming* por WebSocket) fazem ASR + formatação |
| **Local / offline** | n/a | whisper.cpp ou faster-whisper na própria máquina: grátis, privado e sem internet |

**Conclusão de design:** o app deve ter uma **camada de provedores plugável** com dois papéis independentes:

1. **ASR (voz → texto bruto):** OpenAI (gpt-4o-transcribe/Whisper), Gemini Transcribe, Groq Whisper, Deepgram ou Whisper local.
2. **LLM (texto bruto + contexto → texto final):** Claude, GPT, Gemini, local (Ollama) etc.

Credenciais possíveis: OAuth onde o provedor permite oficialmente (ChatGPT) ou chave de API colada pelo usuário. Guardar no Cofre do Windows (`safeStorage`/Credential Manager), nunca em texto puro.

Provedores multimodais (Gemini, GPT-4o audio) podem fazer **as duas etapas numa chamada só**: áudio + contexto → texto formatado.

---

## 3. Arquitetura proposta (nossa, do zero)

```
┌───────────────────────── Electron (TypeScript) ──────────────────────────┐
│ Renderer "barra flutuante": getUserMedia + AudioWorklet (PCM16 16k)      │
│    │ blocos de áudio via IPC (lista explícita de canais no preload)      │
│ Main: máquina de estados da sessão ─► ProviderRouter                     │
│    │   ├─ AsrProvider  (openai | gemini | groq | deepgram | local)       │
│    │   └─ LlmProvider  (claude | openai | gemini | ollama)               │
│    │   SQLite criptografado (histórico, dicionário, snippets, estilos)   │
│    ▼ stdin/stdout JSON (contrato gerado de um JSON Schema)               │
└──────────────────────────────────────────────────────────────────────────┘
┌─────────────── Helper nativo (Rust ou C# NativeAOT) ─────────────────────┐
│ Hook de teclado LL · UI Automation (app, URL, texto ao redor, seleção)   │
│ Inserção: salvar clipboard → setar → SendInput Ctrl+V → restaurar         │
│ Observador de edição pós-colagem (para aprender o dicionário)           │
└──────────────────────────────────────────────────────────────────────────┘
```

Fluxo de uma ditado:
1. **Tecla pressionada:** o helper avisa o main, que abre a sessão.
2. **Contexto:** o helper captura o contexto em paralelo com a gravação.
3. **Durante a fala:** o áudio vai em *streaming* para o provedor ASR (WebSocket/realtime quando houver) ou é acumulado em Opus para envio em lote.
4. **Tecla solta:** commit. O texto bruto, junto com o contexto, o dicionário, o estilo do app e o idioma, vai para o LLM com o nosso prompt de formatação.
5. **Saída:** expansão de *snippets*, depois inserção pelo helper.
6. **Registro:** histórico salvo. O observador de edição propõe palavras novas para o dicionário.

Requisitos práticos:
- Cancelamento por Esc.
- Limite de duração.
- Áudio salvo localmente para reenvio se falhar.
- Fallback para outro provedor se o primeiro passar do *timeout* (a "corrida" que os dois apps usam).

---

## 4. Roteiro sugerido

1. **MVP (1–2 semanas):** captura de áudio, atalho segurar/alternar, um provedor ASR (chave OpenAI ou Gemini), inserção via clipboard + Ctrl+V com restauração e bandeja do sistema.
2. **Formatação com LLM:** prompt próprio para remover vícios de fala, pontuar, fazer *backtrack* e aplicar estilo por app. Provedores Claude, OpenAI e Gemini via chave.
3. **Contexto:** UI Automation no helper (app, URL, texto ao redor, seleção), dicionário pessoal e *snippets*.
4. **Streaming:** realtime/WebSocket do provedor, fallback em corrida e Whisper local offline.
5. **"Entrar com ChatGPT"** (OAuth oficial), tela de contas e provedores, e roteamento por custo/latência.
6. **Extras:** modo comando (editar o texto selecionado por voz), tradução, histórico com busca, estatísticas e aprendizado por edições.

## 5. Fontes sobre as políticas de login
- Anthropic, proibição de OAuth de assinatura em terceiros: https://www.theregister.com/software/2026/02/20/anthropic-clarifies-ban-on-third-party-tool-access-to-claude/5014546 · https://winbuzzer.com/2026/02/19/anthropic-bans-claude-subscription-oauth-in-third-party-apps-xcxwbn/
- OpenAI "Sign in with ChatGPT" / "Use your ChatGPT plan": https://thenewstack.io/sign-in-with-chatgpt/ · https://xenospectrum.com/en/chatgpt-sign-in-subscription-apps/
- Gemini Transcribe: https://ai.google.dev/gemini-api/docs/models/gemini-3.5-transcribe · https://ai.google.dev/gemini-api/docs/live-api/live-transcribe
- OAuth do Gemini em terceiros (fonte não oficial): https://developer.puter.com/tutorials/gemini-oauth/
