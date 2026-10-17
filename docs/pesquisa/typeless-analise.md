# Typeless v2.8.2 (Windows): análise de arquitetura (engenharia reversa para clean-room)

> Objetivo: entender **como** o Typeless funciona para projetar um app próprio de voz→texto. Este documento descreve arquitetura, fluxos, protocolos e técnicas. Não reproduz código do fornecedor; trechos citados são identificadores, nomes de canais/endpoints ou fragmentos de no máximo 3 linhas, usados como evidência.
>
> **Segredos:** o bundle contém **chaves/segredos fixos no código** (passphrase AES do header `X-Authorization`, segredo HMAC de assinatura e DSN do Sentry). Aqui eles aparecem só como `<REDACTED>`. Não foram lidos tokens, cookies, `user-data.json`, Local Storage nem `Network/`.

## 0. Metodologia e fontes

| Fonte | Uso |
|---|---|
| `analysis/extracted/typeless/` (ASAR extraído) | código JS. **Todo o código próprio vem ofuscado com javascript-obfuscator**: string-array rotacionado, `_0xNNNN`, strings em hex via `pe("…")`. |
| `analysis/deob/` | deofuscado por mim com `webcrack --no-unpack` (`main_index.js`, `main_keyboard-helper-child-process.js`, workers, `renderer/*.js`). Os números de linha citados abaixo são desses arquivos. |
| `resources/lib/*/build/windows/x64/*.dll` | tabela de export/import PE e strings ASCII/UTF‑16, extraídas com scripts próprios em `analysis/tools/pe.mjs` e `strs.mjs`. |
| REA (`rea-typeless.json`, `rea doctor`) | o REA está sem provider nativo (Ghidra/IDA "not configured"), então não houve decompilação das DLLs. Da evidência JS do REA usei `summary` (4 BrowserWindows, 1 preload, 6 APIs de contextBridge, 77 operações IPC das quais 63 têm **canal dinâmico**, consequência da ofuscação) e `integrity_contradictions` (hash declarado no ASAR diferente do observado em `better_sqlite3.node`, `koffi.node` e `node_activex.node`, todos unpacked; não é relevante funcionalmente). |
| `resources/drizzle/*.sql`, `app-update.yml` | schema local e updater |
| `%APPDATA%/Typeless.exe/app-settings.json`, `app-onboarding.json`, chaves de `app-storage.json` | estrutura de configurações (somente nomes e campos não sensíveis) |

Escala de confiança: **alta** = visto diretamente no código ou binário; **média** = inferido de vários indícios convergentes; **baixa** = hipótese.

---

## 1. Arquitetura geral

### 1.1 Processos

| Processo | Arquivo | Papel | Confiança |
|---|---|---|---|
| **Main (Electron, ESM)** | `dist/main/index.js` | ciclo de vida, janelas, tray, IPC (~150 handlers), HTTP para a API, SQLite (better-sqlite3 + drizzle), bindings nativos via **koffi** (FFI), updater, Sentry, sync de histórico, captura de contexto, inserção de texto | alta |
| **Child process do teclado** | `dist/main/keyboard-helper-child-process.js`, criado com `child_process.fork` e env `KEYBOARD_HELPER_LIB_PATH` (main l.12008‑12016) | carrega `KeyboardHelper.dll` via koffi e mantém o hook global isolado do main. Se sair com código ≠ 0, o main reinicia (`handleUnexpectedExit`, evento `performance_monitoring_keyboard_monitor_restart_triggered`) | alta |
| **Worker threads** (pool `Go`, até 2 workers, idle 30 s, timeout de task 300 s) | `worker/opusWorker.js` (`processBufferToOgg`) e `worker/chunkSessionWorker.js` (`continuousEncodingSession{Start,Encode,End}`) | codificação Opus via `libopusenc.dll` / `libopuschunk.dll` fora do event loop | alta |
| **Renderers** (React + MUI + XState + i18next) | `dist/renderer/*.html` | ver tabela abaixo | alta |

### 1.2 Janelas (`as = {HUB, LOGIN, FLOATING_BAR, ONBOARDING, SIDEBAR, INTERACTIVE_CARD}`, main l.~70)

| Janela | Entry | Função |
|---|---|---|
| `floating-bar.html` | `fSFyXeKS.mjs` | **coração do app.** Contém a máquina XState `id:"recording"`, o gravador (AudioWorklet), o WebSocket de streaming e a lógica de entrega do texto. Janela `type:"panel"`, `transparent`, `frame:false`, `focusable:false`, `setAlwaysOnTop(true,"screen-saver",1)`, `setVisibleOnAllWorkspaces`, `setIgnoreMouseEvents(true)`; o main rastreia o cursor e alterna o click-through conforme a posição dos elementos (`page:floating-bar-update-positions`) (main l.6636‑6700). |
| `hub.html` | `CUrJFJ42.mjs` | janela principal: Home/insights (echarts), History, Dictionary, Settings, Account/Subscription, About |
| `login.html` | `CXVM4JRM.mjs` | escolha do método de login, que abre o navegador |
| `onboarding.html` | `BexW3fTr.mjs` | tutorial com "playgrounds" (inputs falsos de Slack/Gmail com contexto simulado: `Fr`, `Hr` em `CeEfEbY4.js` l.~14330) |
| `interactive-card.html` | `C0rfQ2hA.mjs` | cartão flutuante com a **resposta do "Ask anything"** (`{userPrompt, answer, webMetadata, selectedText}`) quando não há campo editável para inserir |
| `sidebar.html` | `BEr-rxVz.mjs` | **painel de debug interno**: posições Top/Bottom Left/Right, "Show Surrounding Context", "Editable", "Show Full/Summary". Consome logs via `BroadcastChannel` (`page:set-debug-window-position`). Confiança média quanto a ser só ferramenta interna. |

Todas as janelas usam a sessão `persist:no-proxy-session` com `setProxy({mode:"direct"})`, e o `setPermissionRequestHandler` concede automaticamente só `"media"` (main l.4575‑4605). Confiança: alta.

### 1.3 Preload e IPC

- `dist/preload/index.mjs` expõe `window.ipcRenderer = {on, off, addKeyListener, removeKeyListener, send, invoke, platform}`, um wrapper **genérico** sem allowlist de canais; `window.typelessAppearance.getColorMode()`; e `__SENTRY_IPC__` (Sentry Electron). Faz também o splash e o tema antes do primeiro paint (`--typeless-theme=1`, `--typeless-boot-splash=1`). Confiança: alta.
- Principais canais `ipcMain.handle`, agrupados por domínio (lista completa extraída do main):
  - `audio:*`: `ai-voice-flow`, `abort-ai-voice-flow-request`, `opus-chunk-session-{start,encode,end}`, `opus-compress-by-{buffer,audio-id}`, `clean-opus-audio-file`, `mute/unmute/is-muted`, `get-devices-async`
  - `keyboard-input:*`: `start/stop-input-listener`, `reload-keyboard-shortcuts`, `reset-pressing-keycodes`, `set-watcher-interval`, `get-keyboard-device-list`, `insert-text`, `insert-rich-text`; e `keyboard:type-transcript` (atalho "colar última transcrição")
  - contexto (enum `Mt`): `GET_FOCUSED_APP_INFO`, `GET_FOCUSED_INPUT_INFO`, `GET_FULL_CONTEXT`, `GET_SELECTED_TEXT`, `GET/SET_LAST_FOCUSED_INFO(_TIMER)`; e `context:get-app-icon`
  - `db:history-*` (get/list/upsert/save-audio/delete/cleanup/v2-migration…), `sync-engine:transcription-history:*`
  - `auth:*` (`start-app-login`, `get-access-token`, `get-current`, `logout`…), `rsa:*` (`encrypt`, `get-config`…)
  - `track-edit-text:start-track/stop-track`, `recording-machine:set/get-disabled`
  - `page:*` (abrir/fechar janelas, open-url, devtools…), `updater:*`, `permission:*`, `mixpanel:track-event`, `file:*`, `i18n:*`, `store:use`, `troubleshooting:get-system-info`
- Do main para os renderers: `global-keyboard` (teclas pressionadas, com throttle de 16 ms e resync a cada 50 ms; `gf`, main l.12655+), `user-state-change`, `sync:*`, `updater:*`, `dictionary:word-auto-added`, `appearance:color-mode-changed`.
- Entre janelas: `BroadcastChannel("recording-machine")` e `BroadcastChannel("websocket-voice-typeless")`.

---

## 2. Atalho global / push‑to‑talk

| Item | Conclusão | Evidência | Conf. |
|---|---|---|---|
| Captura | **Hook de teclado low‑level do Win32** dentro do `KeyboardHelper.dll`, carregado via **koffi** num **processo filho**. A DLL importa `SetWindowsHookExA`, `CallNextHookEx`, `UnhookWindowsHookEx`, `GetAsyncKeyState`, `SendInput`, `SetTimer` e `GetMessageA`; strings `"Keyboard hook installed successfully"` e `"Mouse Hook" … "Installed on demand"` (o hook de mouse só é instalado se algum atalho usa botão de mouse). | PE imports/strings; child process l.17‑30 | alta |
| API da DLL | `startMonitor(cb)`, `stopMonitor`, `updateTargetShortcuts(json)`, `resetPressingKeycodes`, `setWatcherInterval(sec)`, `processEvents`, `getKeyboardLayoutInfo(bool)` (mapa scanCode→caracteres normal/shift/altGr por layout), `getKeyboardDeviceList` (SetupAPI: teclado interno vs. externo). Callback `bool KeyboardCallback(int32,int32,int32,char*)` recebe o **JSON com todas as teclas pressionadas**; `(-9999,-9999,-9999)` sinaliza reset. | child process | alta |
| Modelo de eventos | A DLL não decide a feature; ela **reporta o conjunto de teclas pressionadas** e o renderer faz o matching contra `featureShortcutBindings`. A lista de atalhos-alvo é enviada à DLL, possivelmente para bloquear/consumir só essas combinações (há o campo `isBlocked`). | `reloadKeyboardShortcuts` (main l.12765), reducer `da`/`ua` (fSFyXeKS l.~7100‑7300) | alta / média (bloqueio) |
| Watcher | `setWatcherInterval(5)` no boot: um watcher periódico na thread do hook. Provavelmente reinstala o hook ou limpa teclas "presas", porque o Windows remove hooks LL que estouram `LowLevelHooksTimeout`. | main l.12693; strings `WM_SET_WATCHER_INTERVAL`, `WM_RESET_PRESSING_KEYS` | média |
| Supressão de efeitos colaterais | String `"Warning: Win key to release not found"` + `SendInput`: injeta release/teclas fantasmas para evitar que Win/Alt abram o menu Iniciar ou a barra de menu. | strings KeyboardHelper | média |
| Atalhos padrão Windows | `dictationMode:["RightAlt"]`, `askAnythingMode:["RightAlt+Space"]`, `translationMode:["RightAlt+RightShift"]`, `pasteLastTranscript:["LeftCtrl+RightShift+V"]` (macOS: `Fn`, `Fn+Space`, `Fn+LeftShift`). O usuário atual usa `LeftShift+\``, `LeftShift+Space` e `RightShift+\``. | `ia` (main l.4241‑4260), app-settings.json | alta |
| Hold vs toggle | **No 2.8.x o modelo é "toque para iniciar, toque para terminar" (hands‑free).** Ao pressionar, a gravação já começa (`initializingForTapOrHold`). Se a tecla for solta antes de `LONG_PRESS_MS = 600` ms, vai para `recording_active.handsFree` e o próximo toque finaliza. Se ficar segurada mais de 600 ms, o reducer emite `longHold`, a máquina vai para `long_pressing`, **para a gravação** e mostra o alerta "Don't hold. Press … once". Há debounce de 300 ms (`fa`) contra duplo disparo, `DOUBLE_CLICK_MS = 400`, e `Esc` ou tecla errada (`WRONG_KEY.DOWN`) cancela. O estado `pushToTalk` ainda existe mas não é alcançável (legado). | fSFyXeKS l.5851‑5856, 6575‑6830, 7305; strings `floating_bar__alert__do_not_hold_just_press__*` | alta |
| Limite | `MAX_DURATION_MS = 540000` (9 min), com contagem regressiva no último minuto (`COUNTDOWN_BUFFER_MS = 60000`) | fSFyXeKS l.4049 | alta |

---

## 3. Pipeline de áudio

```
getUserMedia (renderer floating-bar)
  └─ AudioContext({sampleRate:16000}) → MediaStreamSource → AudioWorkletNode "typeless-audio-capture"
        (CiCVwjh3.js: downmix para mono, posta Float32 em blocos de 1024 amostras)
  └─ renderer converte para Int16 → buffers; a cada tick de 100 ms verifica se há ≥ 3000 ms acumulados
        → gera um WAV (PCM16 16 kHz mono) do chunk
  └─ IPC audio:opus-chunk-session-encode → worker chunkSessionWorker → libopuschunk.dll
        (sessão contínua: 32 kbps, 1 canal, complexity 9) → bytes Ogg/Opus do chunk
  └─ WebSocket: texto {type:"set_audio_chunk_info", index, size, duration} + frame BINÁRIO com o Ogg
  └─ Ao parar: último chunk, end_audio; WAV completo salvo em DB/arquivo; em paralelo,
        compressão Opus do áudio inteiro (opusWorker/libopusenc) para o fallback HTTP
```

| Item | Conclusão | Evidência | Conf. |
|---|---|---|---|
| Onde captura | **Renderer**, com `navigator.mediaDevices.getUserMedia`. Constraints: `channelCount:1, sampleSize:16, echoCancellation:false, noiseSuppression:false, autoGainControl:false`. | CeEfEbY4 l.13793‑13802, 13935 | alta |
| Sample rate | `jt = 16000` Hz no AudioContext. As opções de "encoder" (48 kHz, `encoderApplication:2049` = OPUS_APPLICATION_AUDIO) parecem resto de um encoder antigo no renderer; o que vai para o servidor é WAV 16 kHz encodado em Opus nativo. | CeEfEbY4 l.11301, 13806‑13815 | alta |
| Captura PCM | AudioWorklet próprio (`typeless-audio-capture`, 1024 amostras por mensagem, com transferência do buffer). Não usa MediaRecorder. | `CiCVwjh3.js` | alta |
| Opus | (a) **chunk-session** (`libopuschunk_session_create(sampleRate, channels, 32000, 1)`, `set_complexity(9)`, `encode_wav_chunk`), um encoder com estado que produz páginas Ogg contínuas por chunk; (b) **arquivo inteiro** (`opus_convert_buffer` em memória com retry dobrando o buffer quando o erro é −5; se falhar, cai para `opus_convert_advanced` via arquivo temporário em `opus_temp`). Configuração `"10x"`: 32 kbps, frame 20 ms, VBR, `signal:auto`. | workers | alta |
| Streaming vs upload | **Streaming em tempo real** por WebSocket durante a fala (chunks de 3 s), com **corrida contra um fallback HTTP**: após `end_audio`, espera `taking_longer_alert_delay_ms` (padrão `Zu = 6000` ms) e, se o WS não respondeu, envia o arquivo Opus inteiro por `POST /ai/voice_flow`. Vence quem responder primeiro; o perdedor é abortado (`startRefineRace`, `sendFallbackEvent`). Com rede fraca (`need_weak_network_downgrade`, por exemplo atraso no encode dos chunks ou backlog de chunks não enviados) vai direto para HTTP. | CeEfEbY4 l.10595‑10790; fSFyXeKS l.5640‑5760 | alta |
| VAD / silêncio | **Não há VAD de fala no cliente.** Há (1) um detector de "microfone mudo": depois de 1 s de gravação, analisa até 5 s com `AnalyserNode` (fftSize 2048) e, se nenhuma amostra se desvia de `silenceThreshold = 1` (domínio byte), aborta com `RECOVERABLE_NO_SPEECH_DETECTED`; (2) gravações sem chunks enviados e com < 0,5 s são descartadas; (3) um detector de "microfone melhor" que compara o RMS de vários microfones e sugere troca. Qualquer VAD/endpointing real fica no servidor. | fSFyXeKS l.4226‑4300, 5730; CeEfEbY4 l.13540‑13720 | alta |
| Extras de UX | Som de start/stop (`record-start`/`record-end`), com atraso de 1200 ms se o mic e a saída forem o mesmo dispositivo (headset) e 300 ms para AirPods; **muta o áudio do sistema** durante a gravação (`UtilHelper.muteAudio`, Core Audio), restaurando no fim; troca de microfone a quente; fallback automático para o mic embutido (`dynamicMicrophoneDegradationEnabled`, `preferredBuiltInMicId`, `deviceIsLidOpen`). | CeEfEbY4 l.13780‑13950 | alta |
| Gravações locais | `%APPDATA%\Typeless.exe\Recordings\<audioId>.ogg` (`Qe = join(userData,"Recordings")`). Primeiro salva o WAV e depois substitui pelo Ogg se `enabledOpusCompression` estiver ativo. Retenção definida por `historyDurationSeconds` (−1 = para sempre), com limpeza de disco (`db:history-trigger-disk-cleanup`). Em debug, os chunks vão para `Recordings/debug/<audioId>/`. | main l.103; `Sf` (CeEfEbY4 l.9935‑9975) | alta |

---

## 4. Backend de transcrição

| Item | Conclusão | Evidência | Conf. |
|---|---|---|---|
| Host | `Fi = "https://api.typeless.com"` (overridável por `__DEV_API_HOST`; aceita também `typeless.now`). Site/login: `https://www.typeless.com`. Updates: `https://typeless-static.com/desktop-release/`. | main l.52‑53; app-update.yml | alta |
| Canal principal | **WebSocket** `wss://api.typeless.com/ws/rt_voice_flow?v=<win_2.8.2>&t=<blob>&m=0`. `t` é um JSON `{token, s, t, d}` cifrado com **AES do CryptoJS (passphrase fixa `<REDACTED>`)**, contendo access token, assinatura HMAC‑SHA1 de `"<ts>:<appver>:/ws/rt_voice_flow:<userId>"` com chave `"<ts>:<segredo REDACTED>"`, timestamp corrigido pelo *clock skew* do servidor (`TYPELESS_TIME_DIFF`) e device id. Uma conexão persistente é reutilizada entre ditados, com fila de mensagens, reconexão em `online` e encerramento por ociosidade após 1 h. | CeEfEbY4 l.10239‑10256, 10260‑10440; fSFyXeKS l.5940 | alta |
| Mensagens cliente→servidor | `start_audio {audio_id, mode, audio_chunk_time, audio_sample_rate, audio_metadata{format:"wav",codec:"pcm",bitrate,channels,sample_rate,bit_depth,need_merge:true}, device_id, locale, audio_context, client_metadata}` · `set_mode_config {mode:"transcript"|"ask_anything"|"translation", parameters{selected_text | output_language}}` · `replace_audio_context` (contexto rico capturado de forma assíncrona e enviado depois do start) · `set_audio_chunk_info` + **frames binários Ogg/Opus** · `set_selected_text` · `ping` · `end_audio {user_over_time, send_time, audio_time, total_duration, start/stop_recording_time, latências mic→stream / mic→1ª amostra, client_metadata}` | enum `sd`; fSFyXeKS l.5590‑5760, 6180‑6240 | alta |
| Mensagens servidor→cliente | `session_started`, `audio_session_started`, `audio_session_ending`, `transcription` (parciais), `transcription_error`, `received_audio_chunk_count`, `pong`, `process_mode`, `refine_completed`, `refine_selected_text`, `refine_error`, `audio_processing_completed`, `audio_processing_error`, `important_notification` (paywall/avisos), `debug_info`, `error` | enum `od` (CeEfEbY4 l.10219‑10237) | alta |
| Fallback HTTP | `POST /ai/voice_flow` em **multipart/form-data**: `audio_id`, `mode`, `audio_file` (Ogg, `audio/ogg`), `audio_context` (**cifrado**, ver §6), `audio_metadata`, `user_over_time`, `send_time`, `is_retry`, `device_name`, `parameters` (JSON com `selected_text` ou `output_language`). Timeout de 40 s, com AbortController. Resposta: `data.{refine_text, delivery, user_prompt, web_metadata, external_action}` + `debug`; erro de quota vem como `important_notification` (paywall). | main l.17830‑17950 | alta |
| Autenticação/assinatura HTTP | Middlewares: `Authorization: Bearer <access>`; `x-locale`; `X-Browser-Name/Version/Major`, `X-App-Version: win_2.8.2`; `X-Authorization` = AES(CryptoJS, chave fixa `<REDACTED>`) de `{X-Env, X-Client-Domain, X-Client-Path, X-Random, t, p: HMAC-SHA1(ts:appver:path:userId, ts:<REDACTED>), d: deviceId, …}`. Os nomes dos headers estão em **hex** no código (`pe("582d…")`). O servidor ajusta o relógio do cliente (time diff) e há contador de erros 418, provavelmente anti-replay/anti-bot. | main l.3196‑3320 | alta |
| Vendor ASR/LLM | **Nenhum vendor aparece no cliente** (sem openai/whisper‑API/groq/deepgram/anthropic/etc.; os "whisper" encontrados são texto de UI do *whisper mode*). Todo ASR e LLM fica atrás de `api.typeless.com`. Único indício: o main resolve links `https://vertexaisearch.cloud.google.com/grounding-api-redirect/` (com HEAD e `redirect:manual`), formato do **Google Search grounding do Gemini/Vertex AI**, usado nas citações (`web_metadata`) do "Ask anything". | main l.18971‑18981 | alta (ausência) / média (Gemini no Ask anything) |

---

## 5. Pós‑processamento por IA

| Item | Conclusão | Conf. |
|---|---|---|
| Onde | **100% no servidor.** O cliente recebe `refine_text` já limpo e formatado. Não há prompts no bundle (as buscas por "You are", `system_prompt` e `prompt_template` só acharam mensagens de erro do i18next). | alta |
| Modos (`xt` → `Sc/gn`) | `voice_transcript` → `"transcript"` (ditado com limpeza: remove fillers, pontua, formata); `voice_command` → `"ask_anything"` (comando de voz: reescrever o texto selecionado ou responder perguntas, com web search); `voice_translation` → `"translation"` (ditado traduzido para `translationModeTargetLanguageCodes`, padrão `en-US`). | alta |
| Personalização | o servidor recebe o contexto do app/campo (§6) e usa o **dicionário pessoal** do usuário (CRUD em `/user/dictionary/*`), `get/set_dictation_settings`, `selectedLanguages`/`autoSelectLanguages` e `locale`. Estilos/tons por app parecem ser decididos no servidor a partir de `active_application` (nome/URL/tipo de campo); não há tabela de tons no cliente. | média |
| `delivery` do Ask anything | `replace` (insere ou substitui a seleção; se o campo não for editável, abre o interactive card), `reply` (abre o **interactive card** com a resposta, citações web e botão de copiar), `external` (abre `external_action.target`, por exemplo os URLs de compose do X/Reddit/Gmail que aparecem no bundle). | alta |
| Saída rica | a resposta pode vir em Markdown (às vezes envolvida em `<MARKDOWN_RESPONSE>`). O cliente converte com **markdown‑it** (`html, breaks, linkify, typographer`), normaliza LaTeX e listas e insere como **HTML + texto alternativo** (`insertRichText`). Ditado comum usa texto puro (`insertText`). | alta |
| Aprendizado por edição | depois de inserir, o main **monitora o campo por até 15 s** (`Mm`, `maxTrackTime`), compara o conteúdo antes e depois (lib `diff`) e envia `{refined_inserted_text, original_input_box, edited_input_box, active_application, mode}` (cifrado) para `POST /user/traits`. O servidor pode responder `auto_add_dictionary {term, user_dictionary_id}`, e o app mostra o alerta "'X' added to your dictionary". | alta |

---

## 6. Consciência de contexto

**Implementação no Windows:** `ContextHelper.dll`, C++ com **UI Automation** (tenta `IUIAutomation6`, cai para 4 e depois 3), threadpool com marshaling COM entre apartments, *cache requests*, timeouts e listeners de eventos UIA (foco, estrutura, propriedade, abrir/fechar janela). Importa `OLEACC!AccessibleObjectFromWindow`, `GetForegroundWindow`, `GetGUIThreadInfo`, `DwmGetWindowAttribute` e `QueryFullProcessImageNameW`. O `InputHelper.dll` cuida de cursor e seleção. **O `winax` (node‑activex) está nas dependências, mas não é referenciado no bundle**: o caminho real é koffi + DLLs próprias. (confiança alta)

| Função nativa | O que lê | Uso / parâmetros |
|---|---|---|
| `getFocusedAppInfoAsync` | `appName`, `bundleId` (exe), `bundlePath`, `processId`, `windowId`, `windowTitle`, `windowBounds`, `isWebBrowser`, `webTitle`, **`webURL`** | URL do navegador lida do *Document element* via UIA (`BrowserHelper::GetBrowserURL`, busca assíncrona com TreeWalker limitada a ~400 ms, cache por janela). Reconhece Chrome, Edge, Firefox, Opera, Brave, Vivaldi, Safari e IE pelo título ou exe, e adiciona `https://` quando falta. |
| `getFocusedElementInfoAsync` | role/controlType, className, name, `editable`, `multiline`, bounds, `hasTextPattern`/`hasValuePattern`, frameworkId, `domIdentifier`/`domClassList` | decide se o campo é editável e qual o tipo (`code_editor` para WebStorm/Cursor/VSCode, senão `text_field`) |
| `InputHelper.getCurrentInputState` | `selectedText`, `beforeText`, `afterText`, `startIndex`, `endIndex` (TextPattern em volta do cursor) | `cursor_state`; Notion web é tratado como caso especial |
| `getFocusedElementRelatedContentAsync(1000,1000)` | texto antes e depois **fora** do campo (ex.: a conversa acima da caixa de resposta) | `surrounding_context` |
| `getFocusedVisibleTextAsync(10000)` | até 10 000 caracteres de texto visível na janela | `visible_screen_content` |
| `getSelectedText` → fallback `getSelectedTextBySimulateCopyAsync` | seleção via UIA; se vier vazia, **simula Ctrl+C** e lê o clipboard | `selected_text` do Ask anything (limite de ~5000 tokens, `Uo`) |
| `setFocusedWindowEnhancedUserInterface` | ativa a árvore de acessibilidade completa do app focado (mais relevante no Chromium e no macOS) | chamado antes de cada captura (`prepareAccessibility`) |

**Payload `audio_context`** (`collectFullContext`, main l.11650‑11740):
`device_environment` (SO, versão, arquitetura, CPU/RAM, locale/região, fabricante/modelo via WMI), `active_application` (`app_name`, `app_identifier`, `window_title`, `window_position`, `app_type: web_browser|native_app`, `app_metadata`, `visible_screen_content`, `browser_context{page_title,page_url,domain}`), `text_insertion_point` (`input_area_type`, `accessibility_role`, `input_capabilities{is_editable,supports_markdown,dom_id,dom_classes}`, `cursor_state{cursor_position,has_text_selected,selected_text,text_before_cursor,text_after_cursor,full_field_content}`, `surrounding_context`) e `context_metadata` (versão, tempos de captura, `is_text_capture_blocked_by_blacklist`, `context_quality` com status/timeout de cada sonda).

**Privacidade e envio:**
- A blacklist/whitelist remota (`/app/get_blacklist_domain`, cache diário) por app (exato/regex) e por URL (exact/prefix/domain/regex), por exemplo o prefixo `docs.google.com/document/d`, desliga a captura de texto visível e da vizinhança.
- O contexto é enviado **cifrado**: `rsa_public_key` vindo de `/user/get_user_info` → AES‑256‑GCM com chave aleatória, chave embrulhada com **RSA‑OAEP‑SHA256**, resultado `{_encrypted, _v:1, _type, _key, _data}`. Se não houver chave, cai para o AES do CryptoJS com passphrase fixa (main l.3840‑3905). O mesmo envelope cifra eventos de telemetria e `/user/traits`.
- No WS, o envio é em duas fases: `start_audio` sai imediatamente com o contexto disponível, e `replace_audio_context` chega depois com o contexto pesado (texto visível e vizinhança, timeout de 500 ms por sonda), **sem atrasar o início da gravação**.

Há também um **polling de "último app focado"** (`SET_LAST_FOCUSED_INFO_TIMER`, evento `onPollingFocusedInfo`), usado pelo rastreio de edição.
Confiança: alta.

---

## 7. Inserção de texto (`InputHelper.dll`)

| Item | Conclusão | Evidência | Conf. |
|---|---|---|---|
| Método | **Clipboard + paste simulado**, não digitação Unicode. `insertText`: salva o clipboard original (formatos prioritários, ignora formatos "unsafe" como imagem e respeita um limite de tamanho), coloca o texto, verifica, **simula o paste com `SendInput`** e restaura o clipboard original **de forma assíncrona numa thread**, com retries se estiver ocupado (`[AsyncRestore] Clipboard busy, retry`). | strings `[insertText] Saving original clipboard...`, `Simulating paste...`, `Starting async clipboard restore...`; imports `OpenClipboard`/`SetClipboardData`/`SendInput` | alta |
| Rich text | `insertRichText(html, text)` cria um `IDataObject` com vários formatos (**CF_HTML** com cabeçalho `Version:1.0 StartHTML…`, **RTF** `{\rtf1\ansi\ansicpg65001…Segoe UI}` e texto puro), usa `OleSetClipboard`, cola e restaura | strings `[insertRichText] Clipboard seeded with multi-format data` | alta |
| Outras | `deleteBackward(n)` (Backspace sintético), `getSelectedText`, `getSelectedTextBySimulateCopyAsync`, `getCurrentInputState` | exports | alta |
| Orquestração | o main bloqueia reentrância (`isInserting`) e espera 500 ms após o paste. Se o campo não for editável, o texto não é colado: abre o interactive card ou copia (`clipboard:write-text`) e mostra um alerta. Falhas geram o evento `error_monitoring_keyboard_paste_failed`. "Colar última transcrição" = `keyboard:type-transcript`. | main l.10855‑10885, 18695; D8qfkgmL l.31830‑31855; fSFyXeKS l.5040‑5060 | alta |

---

## 8. Funcionalidades e banco local

**Funcionalidades** (i18n `BDf7ekjw.js`, endpoints e handlers):
- Ditado, **Ask anything** (comando ou pergunta sobre o texto selecionado, com web search e citações), **Translation mode** (tradução em tempo real para idiomas-alvo), colar última transcrição.
- **Dicionário pessoal**: add/list/update/delete, import de CSV com uma coluna (`file:pick-and-parse-dictionary-csv`) e auto‑add a partir das edições do usuário.
- **Histórico** local com retenção configurável, áudio reproduzível/exportável, retry de transcrições falhas (`RECORD.RETRY_HISTORY`) e **Cloud Sync** opcional (`/transcription_history/push|pull|load_older|wipe|sync_settings|sync_status`, com quota e retenção na nuvem; recurso pago).
- Home/insights: `/user/usage_stats`, `/user/personal_stats`, `/user/insights`, com cards compartilháveis em PNG.
- Idiomas: ≥ 60 locales de reconhecimento (mapa `$s`) e seleção manual ou automática; idioma da UI.
- Seleção de microfone, sons de interação, mutar áudio de fundo, iniciar com o sistema, tema claro/escuro, release notes, feedback e diagnostics report, programa de afiliados e indicação, gift cards, organização/SSO (`/organization/get_info`, `enterprise-policy:updated`).

**Schema SQLite** (`%APPDATA%/Typeless.exe/typeless.db`, drizzle migrations 0000‑0013):
- `history` (legado): `id` (uuid = audioId), `refined_text`, `audio` (blob), `audio_local_path`, `audio_metadata`, `audio_context` (JSON), `focused_app*` (name/bundle_id/window_title/web_title/web_domain/web_url), `status`, `mode`, `mode_meta`, `duration`, `edited_text(+_status, _attempts)`, `languages`, `detected_language`, `mic_device(_info)`, `hasRevertedAI`, `ax_text`/`ax_html`, `debug_info`, `client_metadata`, `user_id`, timestamps; índices por usuário, app, domínio e status (pensados para estatísticas por app).
- `history_v2` (atual, desde 0011): enxuta, com `id, user_id, status, mode, refined_text, duration, created/updated_at, audio_local_path, audio_metadata, app_version, mic_device(_info), client_metadata, mode_meta (json), debug_info, audio_context` + campos de sync `server_updated_at, sync_status ('pending_upload'…), sync_attempt_count, synced_from_cloud`. Há índice parcial de "candidatos a push" (`status='completed'` e com texto, ou Ask anything com `delivery='external'`).
- O registro é criado como **placeholder** no `start_audio` (`createDBPlaceholder`) e atualizado com `status` (`completed`/`dismissed`/`error`), duração e `ai_result`.
- Stores JSON (electron‑store): `app-settings` (atalhos, mic, idiomas, flags), `app-onboarding`, `app-storage` (`accessibilityConfig`, `TYPELESS_TIME_DIFF`, rota, histórico de idiomas de tradução, `userData`), `user-data` (cifrado, **não lido**) e estado de sync.
Confiança: alta.

---

## 9. Auth, plano, updater e telemetria

| Item | Conclusão | Evidência | Conf. |
|---|---|---|---|
| Login | **OAuth com PKCE pelo navegador + deep link.** O app gera `code_verifier` e `state` e abre `https://www.typeless.com/login/app/auth?code_challenge=…&state=…&next=/login/{google|email|apple|sso}`. O site redireciona para **`typeless://auth/google/success?code&state[&is_new_account_created…]`**. O app valida `state` e troca em `POST /oauth/exchange_app_login_code {code, code_verifier, state}`, que devolve `auth_user{access_token, refresh_token, email, user_id}`. Refresh em `/oauth/refresh_access_token`; 401 dispara logout (`TypelessResponseLogoutMiddleware`). | main l.9958‑10050, 14018‑14125 | alta |
| Protocol handler | `app.setAsDefaultProtocolClient("typeless")` + `requestSingleInstanceLock`; a URL chega por `second-instance` (Windows) e é tratada com debounce de 1 s. Outro host: `typeless://price/plan/success`, que recarrega o papel do usuário após a compra. | main l.14018‑14125 | alta |
| Armazenamento de sessão | electron‑store `user-data` com `encryptionKey` (há migração de um formato antigo). O UtilHelper importa `CredReadW/CredWriteW` (Windows Credential Manager), provavelmente para o device id persistente. | main l.9942‑9955; imports UtilHelper | alta / média |
| Plano | `/user/get_user_info` (tier, `subscription_plan_name`, trial, quota de palavras semanais). O **bloqueio é no servidor**: `important_notification` no WS/HTTP gera o paywall no floating bar. A UI de assinatura abre o site. | strings `subscription__usage__weekly_limit_reached`; main l.17925 | alta |
| Updater | `electron-updater`, provider **generic**, `url: https://typeless-static.com/desktop-release/`, canal `latest`, `publisherName: Simply LLC`, `autoDownload=false` (checa, avisa no floating bar e baixa sob demanda ou em silêncio). Instalador NSIS com `elevate.exe`. | app-update.yml; main l.19990‑20170 | alta |
| Telemetria | **Sentry** (`@sentry/electron`, DSN fixo `<REDACTED>` em `ingest.us.sentry.io`, `sendDefaultPii:false`, `tracesSampleRate:0.01`). **Mixpanel via proxy próprio**: `POST /app/metrics_mp` com eventos cifrados (`error_monitoring_*`, `performance_monitoring_*`, com métricas de latência mic→1ª amostra, compressão etc.). Também envia `/user/diagnostics_report` e logs de gravação sob demanda. | main l.20617‑20625, 6950‑6990 | alta |

---

## 10. O que vale replicar, e limitações

**Técnicas que valem a pena:**
1. **Hook de teclado num processo filho**, com watcher, restart automático e reporte do *conjunto* de teclas pressionadas (o matching fica em JS). Isso isola crashes e travas do hook LL e permite atalhos arbitrários (incluindo modificadores sozinhos, como RightAlt).
2. **Streaming com corrida HTTP de fallback**: WS persistente e pré‑aquecido, chunks Opus de 3 s durante a fala, e no fim uma corrida WS × POST multipart com atraso de 6 s. A latência fica baixa e o resultado é robusto em rede ruim. Detecção de "rede fraca" pelo backlog de chunks.
3. **Opus nativo em worker** com encoder de sessão (estado contínuo entre chunks) e fallback buffer→arquivo. São cerca de 32 kbps, 16× menos que o WAV.
4. **Captura de contexto em duas fases** (contexto barato no `start_audio`, rico via `replace_audio_context`), com timeouts por sonda e métricas `context_quality`. Blacklist remota para privacidade e cifragem híbrida RSA‑OAEP + AES‑GCM do contexto.
5. **Inserção via clipboard multi‑formato** (HTML + RTF + texto) com backup e **restauração assíncrona** do clipboard. Fallback para card ou cópia quando o foco não é editável (detectado via UIA).
6. **Loop de aprendizado**: observar edições do usuário logo após a inserção e devolver ao servidor (auto‑dicionário).
7. UX: som de início atrasado em headsets (evita o som cair na gravação), mutar mídia de fundo, detecção de mic mudo, sugestão de microfone melhor, floating bar não focável e click‑through dinâmico, placeholder no DB antes do resultado (nada se perde se o app cair; o retry usa o áudio salvo).
8. Máquina de estados explícita (XState) para gravação/teclas/erros. O modelo "tap‑toggle" com cancelamento por long‑press evita ambiguidade.

**Limitações e pontos fracos observados:**
- Totalmente dependente da nuvem: sem ASR ou LLM local e sem modo offline (há strings `offline`, só para avisar).
- Sem VAD no cliente: silêncio longo é enviado e cobrado. O "silence detector" só pega mic morto.
- Preload expõe `ipcRenderer.invoke/send` **genéricos**, sem allowlist de canais (o REA registra 0 "sender validation observations"): superfície grande se algum renderer carregar conteúdo remoto.
- Segredos fixos no cliente (passphrase AES, segredo HMAC) e "segurança por ofuscação". Para um app próprio, prefira tokens de curta duração emitidos pelo servidor e TLS + assinatura no servidor.
- Inserção via Ctrl+V pode falhar em apps que bloqueiam paste, em terminais e em campos elevados (UIPI) quando o app não roda como admin. A restauração assíncrona do clipboard pode entrar em corrida com gerenciadores de clipboard.
- UIA em Electron/Chromium só expõe a árvore completa depois de "ligar" a acessibilidade, com custo de CPU. Por isso há timeouts de 400‑500 ms e degradação graciosa.

---

### Apêndice: mapa rápido de evidências

| Assunto | Arquivo (deob) / local | Identificador |
|---|---|---|
| Hosts / constantes | `deob/main_index.js` l.52‑59 | `Fi`, `Nu`, `is`, `Ui`, `cr` |
| Atalhos padrão | `deob/main_index.js` l.4241 | `ia`, `Mn()` |
| Settings schema | `deob/main_index.js` l.4272 | `new electron-store({name:"app-settings"})` |
| HTTP client / assinatura | `deob/main_index.js` l.3196‑3320, 10070‑10147 | `Xh.getAPIEncryptHeaders`, `Mg`, `Zi`, `Us` |
| Cifra híbrida | `deob/main_index.js` l.3840‑3905 | `rsaAesEncrypt`, `sa()` |
| /ai/voice_flow | `deob/main_index.js` l.17830‑17950 | `audio:ai-voice-flow` |
| Contexto | `deob/main_index.js` l.10400‑10560, 11380‑11740 | `Se`, `collectFullContext` |
| Inserção | `deob/main_index.js` l.10830‑10930 | `ii` (InputHelper) |
| Edit tracking | `deob/main_index.js` l.17230‑17500 | `Mm`, `/user/traits` |
| Deep link / PKCE | `deob/main_index.js` l.9958, 14018 | `createAppLoginUrl`, `rm()` |
| WS protocolo | `deob/renderer/CeEfEbY4.js` l.10200‑10790 | `sd`, `od`, `cd()`, `Tf` |
| Gravador | `deob/renderer/CeEfEbY4.js` l.11300‑11330, 13780‑14320; `CiCVwjh3.js` | `jt=16000`, AudioWorklet |
| Máquina de estados | `deob/renderer/fSFyXeKS.mjs` l.5850‑6830, 7100‑7540 | `be.LONG_PRESS_MS`, `ze.MAX_DURATION_MS`, `En()` |
| Workers Opus | `deob/main_worker_*.js` | `libopuschunk_session_*`, `opus_convert_*` |
| DLLs | `resources/lib/*/build/windows/x64/` | exports/imports via `analysis/tools/pe.mjs` |
