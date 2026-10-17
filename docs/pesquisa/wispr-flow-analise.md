# Wispr Flow v1.6.1174 (Windows): análise de arquitetura (engenharia reversa clean-room)

> Objetivo: entender **como** o app funciona (arquitetura, fluxos, protocolos, modelos de dados e técnicas) para servir de referência a um app próprio de voz para texto. O relatório não reproduz código do produto. As evidências são identificadores, nomes de endpoints ou trechos de até 3 linhas.
> Segredos: o bundle traz chaves e tokens de cliente embutidos (veja §9.4). **Os valores foram omitidos.** Não foram lidos `session.json`, Local Storage, Cookies nem Network.
>
> Legenda de confiança: **[alta]** = confirmado em código ou string; **[média]** = inferido de vários indícios; **[baixa]** = hipótese.

Materiais analisados:
- `analysis/extracted/wispr/` (ASAR extraído): `.webpack/main/index.js` (~10 MB), chunks, workers e `renderer/*`.
- `resources/migrations/*.js` (175 migrations), `resources/ax-inspect*.mjs` e `Release/Wispr Flow Helper.exe`.
- Estrutura (somente as chaves) de `config.json` e `feature-flags-cache.json`.
- Evidências REA em `rea-wispr.json`: inventário de 1053 módulos JS, 76 endpoints e 81 "exposures" de preload. O REA não contém dados do helper.

---

## 1. Arquitetura geral

### 1.1 Visão macro [alta]

```
┌────────────────────────── Electron 42 (main process, Node) ───────────────────────────┐
│ index.js: estado global (zustand + @zubridge/electron), máquina de estados da ditado, │
│ cliente gRPC (TranscriptionService), cliente HTTP (AriaWebClient → api.wisprflow.ai), │
│ sqlite3 + Sequelize/umzug (flow.sqlite), Sentry, PostHog/Segment, autoUpdater,        │
│ Jabra SDK, sistema de extensões (utilityProcess), agentes (Claude Code CLI + MCP)     │
│   ├─ worker_threads: opusEncoder.worker / incrementalOpusEncoder.worker (meetings)    │
│   ├─ profilingWorker.js                                                               │
│   ├─ utilityProcess: extensionBootstrap.js (1 por extensão), ax-inspect-server        │
│   └─ child process: "Wispr Flow Helper.exe" (.NET 10 NativeAOT) ←stdin/stdout JSON→   │
└───────────────────────────────────────────────────────────────────────────────────────┘
        ▲ ipcMain/ipcRenderer + zubridge (sincronização de estado)
┌───────┴──────── Renderers (React 18, preload idêntico em todos) ──────────────────────┐
│ hub (UI principal + **captura de áudio** via AudioWorklet), status (Flow Bar),        │
│ overlay, scratchpad, contextMenu, feature_tour, accessibility_drop (mac),             │
│ meeting_recorder (Notetaker), meeting_ax_inspector (debug)                            │
└───────────────────────────────────────────────────────────────────────────────────────┘
```

Evidências:
- `package.json` declara `main: ".webpack/main"`, Electron Forge + webpack, `electron 42.11.2`, e as dependências `@zubridge/electron`, `sqlite3`, `sequelize`, `umzug`, `@grpc/grpc-js`, `@protobuf-ts/grpc-transport`, `@sentry/electron`, `posthog-node`, `@supabase/supabase-js`, `@workos-inc/node`, `@gnaudio/jabra-js` e `@modelcontextprotocol/sdk`.
- Scripts `generate-helper-{ts,swift,csharp}-types` usam quicktype a partir de `src/api/helper/schema.json`, com top-level `HelperAPI`. O mesmo contrato gera tipos para TS, para o helper Swift (mac) e para o helper C# (Windows).

### 1.2 Janelas (renderers) [alta]

| Pasta | Função |
|---|---|
| `hub` | App principal. Páginas: Dictation, MyVoice, Insights, Dictionary, Snippets, Style, Transforms, Notes, Tasks, Notetaker, Extensions, Settings. **Também hospeda o motor de captura do microfone.** |
| `status` | **Flow Bar**, a "pílula" flutuante. Canais `status:audioLevel`, `status:micSilence`, `status:dictationStatus`, `status:commandModeStatus`, `status:currentWPM`, `status:dockPosition`. Preferência `statusDockEdge:"bottom"`. A barra é arrastável (`can-drag-flow-bar`). |
| `overlay` | Janela transparente que hospeda painéis de extensões (`overlay:mountExtensionPanel`). |
| `scratchpad` | Editor rápido de notas com abas (`scratchpad:saveNote`, `tabCreate/Detach`). |
| `contextMenu` | Popups da Flow Bar: seletor de auto-polish, diff, chat "Instruct", "fetch link". |
| `feature_tour` | Tour de onboarding. |
| `accessibility_drop` | Guia de permissão de Acessibilidade (macOS). |
| `meeting_recorder` | Notetaker: transcrição ao vivo, falantes, resumos (cerca de 100 canais `meetingRecorder:*`). |
| `meeting_ax_inspector` | Ferramenta de debug da árvore AX de apps de reunião. |

### 1.3 Preload / IPC [alta]

Os 9 `preload.js` são idênticos. O REA confirma as exposures `electron.ipc.*`, `electron.clipboard.*`, `zubridge.getState` e `zubridge.dispatch`. O preload expõe:

- **`window.electron`**:
  - `ipc.invoke/send/on/off`: pass-through genérico, **sem allow-list de canais** (ponto fraco de segurança).
  - `shell.openExternal`, restrito a http/https/mailto.
  - `clipboard.writeText/write`.
  - `platform.*`.
  - `paths.appSupportDir` e `paths.logDir`, vindos das variáveis `WISPR_APP_SUPPORT_DIR` e `WISPR_LOG_DIR`.
  - `files.getPathForFile`.
- **`window.zubridge`**: sincroniza um store Zustand único do main com todas as janelas. Canais `zubridge:get-state`, `state-update`, `dispatch`, `register-thunk` etc.
- **`window.__SENTRY_IPC__`**: ponte do Sentry.
- **Canais com namespace**: `dictation:*`, `media:*`, `mainState:*`, `hub:*`, `history:*`, `auth:*`, `billing:*`, `calendar:*`, `keyboard:*`, `ble:*` etc.

### 1.4 Helper nativo do Windows e seu transporte IPC [alta]

- **Binário**: `Wispr Flow Helper.exe` é um **.NET 10 NativeAOT** (win-x64), sem cabeçalho CLR. Por isso os comandos `inspect-managed-*` do REA não se aplicam. O PDB aponta para `windows-helper-app\Wispr Flow Helper\bin\Release\net10.0-windows\win-x64\native\`. Namespaces: `WisprFlowHelper.IPC`, `.Uia`, `.Wasapi`, `.AXContext`.
- **Inicialização**: o main resolve `${resources}\Release\Wispr Flow Helper.exe` e o lança como processo filho. Backoff de relançamento `[0,1s,2s,4s,8s,16s]`. O main passa config por env/args: `sentryDSN`, `segmentWriteKey`, `postHogProjectKey`, `environment`.
- **Transporte: stdin/stdout** (não usa named pipe nem gRPC). Classe `IPCClient` no helper (`SetupStdinReader`, `HandleRequest`, `SendRequestAndWait`, `WriteMessage`).
  - Framing: mensagens JSON separadas pelo delimitador `|`, com escape (`+`→`+1`, `|`→`+2`). Limite de 100.000 caracteres por mensagem.
  - Envelope: `{"HelperAPIRequest":{<Tipo>:{payload}|true, uuid, sentryTrace, sentryBaggage}}` ou `{"HelperAPIResponse":{...}}`. A correlação entre pedido e resposta é feita por `uuid`.
  - Erros chegam como `HelperAPIError{type, description, params}`.
  - Watchdog bidirecional: o helper se encerra se o Electron parar de responder ("Helper self-terminating: no IPC response within threshold"). O main faz keepalive (`KEEPALIVE_PING_THRESHOLD_MS=2e3`, `KEEPALIVE_RELAUNCH_THRESHOLD_MS=15e3`).
- **Catálogo de mensagens**: cerca de 102 tipos de request (nos dois sentidos) e 28 de response. Os principais:
  - Do main para o helper:
    - Contexto: `GetTextBoxInfo`, `GetActiveAppInfo`, `GetSelectedTextViaCopy`, `StoreFocusedAppAndElement`/`FocusStoredAppAndElement`, `GetDictatedTextPosition`, `SetAccessibilityTreeCapture`.
    - Entrada e ditado: `PasteText`, `SimulateKeyPress`, `UpdateShortcuts`, `DictationStart`/`DictationStop`.
    - Som e mídia: `PlayDictationStartSound`, `SetMicrophoneHoldersMonitor`.
    - Reuniões: `PositionBrowserWindow`, `Show/HideFloatingWebPanel`.
    - Outros: `UpdateFeatureFlags`.
  - Do helper para o main:
    - Teclado e entrada: `KeypressEvent{eventType,key,index}`, `InputEvent`.
    - Contexto: `AppInfoUpdate`, `AppContextUpdate{nearestTexts,...}`, `AppContextHTML`, `AccessibilityTreeHTML`, `CursorContextUpdate`.
    - Texto inserido: `UpdateEditedText`, `PasteOutcome`/`PasteAnalytics`, `ClipboardChanged`.
    - Áudio e mídia: `IsMediaPlayingUpdate`, `MicrophoneHoldersChanged`.
    - Reuniões: `MeetingSpeakerChange`, `TabStripRowChanged`, e outras.
  - Payloads-chave:
    - `TextBoxInfo{contents, selectedText, beforeText, afterText, isEditable, accessibilityIsFunctioning, focusedElementHash}`
    - `ActiveAppInfo{appName, bundleId, url, windowTitle, codingCliAgent}`
    - `PasteText{text, pasteId, htmlText?}`

### 1.5 Workers e processos auxiliares [alta]

- `opusEncoder.worker.js` e `incrementalOpusEncoder.worker.js` rodam como worker_threads com `opusscript` (WASM, `opusscript_native_wasm.wasm`).
  - Codificam e validam **Ogg/Opus de reuniões** (mic + sistema, dois canais) e fazem o caminho inverso (`decode`, `decode_wav`).
  - O encoder incremental expõe o protocolo `incremental_start/advance/finalize`.
  - Validam páginas Ogg (CRC, sequência, `OpusHead`). Há até um teste de "memory gate" no `package.json`.
- `profilingWorker.js` faz profiling de CPU.
- `extensionBootstrap.js` roda via `utilityProcess.fork`, um processo por extensão (§8.7).
- `agentToolBridge.js` é um servidor MCP stdio mínimo (§8.7).
- Os dois `.node` com hash em `.webpack/main/` **não são módulos próprios**. São stubs de webpack que carregam `lib/crypt32-ia32.node` e `lib/crypt32-x64.node` do pacote **`win-ca`**, que lê o repositório de certificados raiz do Windows e o injeta no TLS do Node/gRPC (`combinedCerts`, `createSecureContext({ca})`).
- Os `.proto` em `native_modules/proto` (`channelz.proto`, `xds/*`, `validate.proto`) também não são do produto: vêm do `@grpc/grpc-js`. Os protos do produto (`flow_api.v1.*`) estão compilados dentro do `index.js` via protobuf-ts (§4).
- Também em `native_modules`: `node_sqlite3.node` e `jabra-device-connector/win32` (SDK .NET da GN Audio/Jabra rodando como subprocesso).

---

## 2. Atalho global / push-to-talk

### 2.1 Captura de teclas [alta]

- **A captura de teclas é feita no helper nativo**, não no Electron. O helper usa `SetWindowsHookExW` com loop `GetMessageW` próprio ("Starting keyboard service"), o que corresponde a um hook de baixo nível `WH_KEYBOARD_LL` [média para o tipo exato]. Há também um hook de mouse, que suporta botões 4–10 e "Mouse Flow".
- O helper **transmite todos os eventos** como `KeypressEvent`, e o main faz o *matching* contra os atalhos configurados (`prefs.user.shortcuts`).
- O helper também lê os atalhos (`UpdateShortcuts` e `config.json` em `%APPDATA%`) para **suprimir** teclas. Exemplos: "Suppressing because single key shortcut" e o tratamento de Caps Lock (flag `windows-caps-lock-shortcut`).
- **Mascaramento da tecla Win**: para o menu Iniciar não abrir ao soltar Ctrl+Win, o helper envia uma "atomic masking sequence" e simula key-up. Isso é controlado pelas flags `windows-shortcut-masking-v2` e `windows-key-up-simulation`.
- **Teclas presas**: `CheckStaleKeys` → `StaleKeysResponse`, usando `GetAsyncKeyState`.
- `globalShortcut` do Electron só é usado para atalhos secundários: `Alt+K` (FlowFetch) e `Escape` no overlay de drag.

### 2.2 Atalhos padrão (enum `ptt, popo, lens, ...`) [alta]

| Ação | Windows | macOS |
|---|---|---|
| Push-to-talk (`ptt`) | **Ctrl+Win** | Fn |
| Hands-free (`popo`) | **Ctrl+Win+Space** (UI: "Double tap…") | Fn+Space |
| Command Mode (`lens`) | **Ctrl+Win+Alt** | Fn+Ctrl |
| Colar último texto | Shift+Alt+Z | Cmd+Ctrl+V |
| Copiar último texto | Shift+Alt+X | Cmd+Ctrl+C |
| Cancelar | Esc | Esc |
| Polish prompts 1..9 | Win+Alt+1..9 | Opt+1..9 |

- **Hold vs. hands-free**: o PTT grava enquanto as teclas estão pressionadas. O hands-free (`popo`) alterna gravação contínua. O histórico registra o modo em `transcriptCommand ∈ {ptt, popo, lens, command}`. Há uma "promoção" de PTT para hands-free durante a gravação (ex.: anel BLE: "Hands-free promotion from ring").
- **Extensões** podem registrar gestos `tap/doubleTap/holdStart/holdEnd` com `holdThresholdMs` e `doubleTapWindowMs` configuráveis.

---

## 3. Captura de áudio

### 3.1 Onde e em que formato [alta]

- **A captura acontece no renderer `hub`**, via `getUserMedia` + `AudioContext` + **AudioWorklet**. O helper **não** captura o microfone; ele só monitora via WASAPI.
- Constraints do microfone: `echoCancellation:false, noiseSuppression:false, autoGainControl:false, sampleRate:16000, channelCount:1`. O processamento do navegador é desligado para entregar áudio "cru" ao ASR.
- O worklet `recorder-processor` (`dist/recorderWorklet.js`) gera **chunks de 640 amostras = 40 ms a 16 kHz** e converte Float32 → **PCM Int16**. Cada chunk carrega o volume em dB.
- Envio ao main via `ipcRenderer.send("dictation:audioChunk", {packet, index, volume, duration:40, encoding:"wav"|"opus", transcriptionEntityUuid})`.
- **Opus opcional**: WebCodecs `AudioEncoder({codec:"opus", sampleRate:16000, numberOfChannels:1, bitrate:64000})`, sob as flags `use-opus` e `opus-desktop-experiment`. O protobuf tem `AudioEncoding {WAV, OPUS}`.
- Sinks silenciosos (`setSinkId({type:"none"})`) e recuperação de AudioContext ("AudioContextRecovery") cobrem bugs do Chromium no Windows.

### 3.2 Streaming incremental vs. upload no final [alta]

- **O áudio é transmitido durante a fala**: o main repassa os pacotes ao stream gRPC bidirecional enquanto o usuário fala (`Payload.audio_packets.items`, até 18000 itens).
- Ao soltar a tecla, o cliente envia `commit=TRUE`. O servidor já processou a maior parte do áudio, o que reduz a latência percebida.
- Fallback HTTP (§4.3) com o áudio inteiro, limitado a 30 s (`HTTP_FALLBACK_MAX_AUDIO_DURATION_MS=3e4`).
- Preferência `streamAudio` em `config.json`.

### 3.3 VAD, silêncio e qualidade [média]

- **Não há modelo de VAD local.** O silêncio é detectado pelo volume dos chunks (`status:micSilence`, notificações `NoAudio`, `NoAudioDuringDictation`, `AudioQualityIssue`).
- O servidor devolve `audio_snr`, `audio_volume` e `UserActions{check_mic, check_language}` no `State`. Quem decide "mic ruim" ou "idioma errado" é o servidor.

### 3.4 Seleção de microfone [alta]

- `enumerateDevices` com `deviceId:{exact}`.
- Ranking de dispositivos (`rankedAudioDevices`, `overrideAudioDeviceId`) e um "mic quiz" no onboarding.
- Tratamento de notebook fechado (`NoClamshellBuiltInMic`).
- Proteção contra troca repetida do mic padrão e timeout de 8 s no `getUserMedia`.

### 3.5 Áudio do sistema durante o ditado [alta]

- No helper, `VolumeManager` silencia ou abaixa o volume das sessões de outros apps ("Playing dictation start sound and silencing media") e depois o restaura.
- `[MediaTransport]` pausa e retoma players conhecidos (Spotify etc.) conforme as preferências `shouldMuteAudio` e `shouldPauseAudio`.
- Sons de início e fim em `static/media/dictation-start*.wav`.

### 3.6 Jabra [alta]

- `@gnaudio/jabra-js` roda no **main** e usa o subprocesso `jabra-device-connector/win32` (DLLs GNAudio).
- Uso: **detecção de "wear"**. Ao colocar o headset, o app troca para o microfone do Jabra; ao tirar, volta ao anterior. Logs: "[Jabra] Setting up wear detection for supported device".
- Gate pela flag `jabra-wear-detection` e pela preferência `jabraWearDetectionEnabled`, que vem desligada por padrão.

---

## 4. Backend de transcrição

### 4.1 Hosts [alta]

| Uso | Host |
|---|---|
| gRPC de ditado (padrão) | `inference.wisprflow.com` |
| gRPC alternativo | `model-<id>.grpc.api.baseten.co` (ex.: `v31pl413`), `*.modal.direct` (Modal) |
| Override dinâmico do host | `GET https://inference-info.wisprflow.com/dictation_url.txt` (só aceita hosts de uma allow-list) |
| Geo-probe | `GET /geo/base10/grpc-servers` → mede latência TCP:443 de cada `model-<id>.grpc.api.baseten.co` e escolhe o menor (`grpc-geo`) |
| Fallback HTTP | `https://chain-o232k03l.api.baseten.co/environments/production/run_remote` (Baseten "Chains") |
| ASR candidato (dogfood) | `wispr-ai--annabel-omni-dogfood-flowgrpcserver.us-east.modal.direct` (`use-candidate-asr`) |
| API REST ("Aria web") | `https://api.wisprflow.ai`, `https://api-east.wisprflow.ai`, WebSocket `wss://api.wisprflow.ai/` |

### 4.2 Protocolo principal: gRPC bidirecional (protobuf `flow_api.v1`) [alta]

- **Serviço**: `flow_api.v1.TranscriptionService`, com `Transcribe` (unário) e **`TranscribeStream`** (bidirecional). Usa `@grpc/grpc-js` + protobuf-ts, TLS com CAs do sistema (win-ca) e token de acesso nos metadados.
- **`Request`**: `init` | `context` | `payload` | `commit`.
  - **`Init`** = `metadata` + `preferences` + `state`.
    - **`Metadata`**: `user_id`, `session_id`, `request_id` (UUIDs), `audio_encoding` (WAV/OPUS), `environment`, `client{name, platform, version}`, `debug`, `referral_code`, `always_wait_scribe`.
    - **`Preferences`**:
      - `user{first_name,last_name,email}` e `language[]` (enum com dezenas de idiomas).
      - `vocabulary` (**StaticVocabulary**): `dictionary_personal`, `dictionary_team` e as variantes `*_starred`.
      - `replacements`: maps `replacements_personal/team` e `snippets_personal/team`.
      - `style_config`:
        - `general_style{personal, work, email, other}`, onde cada categoria recebe `WritingStyle ∈ FORMAL/CASUAL/VERY_CASUAL/EXCITED/GENZ`.
        - `override_style`.
        - `tagging{slack}`.
        - `signature{flow_signature_prefix, sign_emails}`.
        - `editing_strength ∈ VERBATIM/LIGHT/MEDIUM/HEAVY`.
  - **`Context`**:
    - `app{name, bundle_id, url, type}`, com `AppType ∈ OTHER/BROWSER/PERSONAL_MESSAGING/WORK_MESSAGING/EMAIL/CHATBOT/DEVELOPER`.
    - `textbox{contents, before_text, selected_text, after_text}`.
    - `vocabulary` (**DynamicVocabulary**): `screen_content_ax`, `screen_content_ocr`, `variable_names`, `file_names`.
    - `user_identifier`, `content_text` (textos próximos), `content_html` (árvore AX em HTML) e `session_dictation_apps[]`.
    - `screenshot` (bytes; enviado vazio no código atual).
    - `conversation{id, participants, messages[]}`, com `ChatRole USER/HUMAN/ASSISTANT`.
  - **`Payload`**: `audio_packets.items[]` (bytes) ou `audio_file.data`.
  - **`Commit`**: `TRUE/FALSE`, que sinaliza o fim do áudio.
- **`Response`**: `result` | `state` | `all_states[]` | `heartbeat{audio_received_seconds, commit_ack}`.
  - **`State`**:
    - `progress{transcriber, transcriber_finished, formatter, formatter_finished, post_processing_finished}`.
    - `raw_text` e `formatted_text` (`Text{content, num_tokens, languages}`).
    - `confidence`, `user_actions`, `candidate_beams`, `audio_snr`, `audio_volume`, `mean_alignment_score`.
  - **`Result`**:
    - `output` (`Transcription{html, plaintext, num_tokens, languages, confidence, language_detection_low_confidence}`).
    - `audio_duration`, `response_time`, `signature_status`, `status ∈ FORMATTED/ERROR/RAW_TRANSCRIPT`.
    - `stats{word_deletions, context_word_count, word_substitutions}`.
    - `transcript_origin ∈ {internal, external, internal_experimental, canto_1.0, canto_1.0.1, canto_1.1}`.
    - `server_address`, `format_skip_reason`.
  - O texto chega em **plaintext e HTML** (o HTML serve para colar listas e formatação rica).
- **Robustez**:
  - Heartbeat de 4 s, ou 2 s após o commit (`HEARTBEAT_TIMEOUT_MS`, `POST_COMMIT_HEARTBEAT_TIMEOUT_MS`).
  - `MAX_SERVER_AUDIO_LAG_SECS=2`.
  - "Retry blacklist" de servidores.
  - Recuperação de cache DNS (`clearHostResolverCache`).
  - Telemetria de transporte: proxy do SO, cadeia de certificados, `transport_delivered_by`.
- **Estados intermediários**: `updateProcessedIndexFromState` converte `progress` (duração já transcrita/formatada) em índice de pacotes. Dá para saber o que já foi processado e, junto com `SkipAhead`, evitar reenvio.

### 4.3 Fallback HTTP e corrida entre gRPC e HTTP [alta]

- Se o heartbeat expira, `startParallelHttpFallback` dispara um POST ao **Baseten `run_remote`** com o áudio (WAV ou Opus). A flag `grpc-http-race` habilita a corrida, e o vencedor é registrado em `raceWinner`.
- **Corpo do POST** (`serializeFlowRequest`):
  - Áudio e autenticação: `access_token`, `audio` ou `audio_packets`, `pipeline` (passos `TRANSCRIBE, ALIGN, FORMAT[, LOWERCASE_SENTENCES]`).
  - `context`:
    - `app{name,bundle_id,type,url}`.
    - Vocabulário: `ax_context`, `ocr_context`, `variable_names`, `file_names`, `dictionary_context` (com os starred primeiro).
    - Usuário e campo: `user_first_name/last_name`, `textbox_contents` (limitado a 500 caracteres antes e depois do cursor), `content_text`.
  - Estilo e idioma: `personalization_style_settings`, `language[]`.
  - Continuidade entre ditados: `prev_asr_text`, `prev_llm_text`, `prev_detected_language`, `last_nonempty_status`.
  - `metadata{session_id, client_platform, client_version, transcript_entity_uuid}`.
- Resposta em JSON ou **msgpack** (`use-msgpack`), com métricas `total_time`, `asr_time` e `llm_time`.
- Resultado final local: `status ∈ formatted / raw_transcript / fallback / empty / error / no_audio / timeout ...`.

### 4.4 Endpoints REST legados ou auxiliares em `AriaWebClient` [alta]

- `/llm/api`: transcrever e formatar num único POST (áudio + `properties{app_type, language, before/after/selected_text, dictionary}`).
- `/llm/asr` e `/llm/asr_audio_chunks`, rotulados no código como **`transcribeOpenAI`**: caminho de fallback via ASR OpenAI-like.
- `/llm/formatting` envia `model_name` **`openpipe:llama3-1-8b-12-09-2024`**, ou `openpipe:llama3-1-05-21-data-email` para e-mail. É um indício de **Llama 3.1 8B fine-tuned via OpenPipe** como formatador, pelo menos historicamente.
- `/llm/format_non_english`, `/llm/detect_formality`, `/llm/check_sensibility` (score de "faz sentido" com before/after text), `/llm/extract_asr_words`, `/llm/extract_edited_words`, `/llm/ocr` (nomes próprios a partir de screenshot), `/llm/classify_intent`, `/llm/command_mode(_route)`, `/llm/instruct_mode`, `/llm/polish_text`, `/llm/chat`, `/llm/completion` (proxy genérico de LLM).

### 4.5 Fornecedores de ASR e LLM (pistas) [média]

- **Enum `Origin` do ASR**: `MIXTURE, WHISPER, SCRIBE, VOXTRAL, QWEN`, além de `always_wait_scribe`. Sugere um **ensemble ou roteamento** entre Whisper (OpenAI), Scribe (provavelmente ElevenLabs) [baixa], Voxtral (Mistral) e Qwen-ASR, mais o modelo próprio "canto_1.x" (`transcript_origin`).
- **Infra de inferência**: Baseten e Modal [alta].
- **Notetaker**: o refine de reuniões usa **Soniox** (zod: `primary: soniox | wispr-chorus`, `fallback: ... | open-ai`) [alta].
- **LLMs do Command/Instruct Mode**: `claude-haiku-4-5` (instruct, padrão), `claude-sonnet-4-5`, `claude-opus-4-6`, `gpt-5.5` (classificador), `gpt-realtime-2` (voice actions realtime), `gpt-oss-120b` via OpenRouter/**Cerebras**, `google/gemini-3.5-flash(-lite)` e `gemini-3-flash-preview` (rotular links, settings), `gpt-5.6-luna` (chat do notetaker). Todos passam **pelo backend** (`provider_config{kind: anthropic|openrouter|cerebras, model}`) [alta].
- **Fallback local / on-device**: **não existe**. Não há onnx, ggml nem whisper.cpp. Sem rede o app só mostra a notificação `NoInternet` [alta].

---

## 5. Pós-processamento de IA

| Recurso | Onde | Evidência / confiança |
|---|---|---|
| Formatação, pontuação, remoção de fillers, listas | **Servidor** (passo `FORMAT` do pipeline; `editing_strength` VERBATIM…HEAVY; `autoCleanup.level`) | [alta] |
| Autocorreção falada ("actually / scratch that / I mean / no wait…") = "Backtrack" | **Servidor**. O cliente só detecta a frase-gatilho no ASR que sumiu do texto formatado (`word_deletions ≥ n+2`) para mostrar uma dica (`SmartFormattingBacktrack`) | [alta] |
| Estilos por categoria de app | Servidor, com `GeneralWritingStyle{personal,work,email,other}`. O cliente classifica o app (`AppType`) por bundle/URL usando uma tabela grande embutida (Slack, Gmail, Outlook, WhatsApp, Cursor, ChatGPT…) | [alta] |
| Tone matching / "My Voice" | Servidor. Usa amostras de escrita (`UserContext.writingSamples`), `UserVoicePreferences` (regras faladas tipo "sempre formal com João no Gmail") e o histórico editado no mesmo app/conversa (`toneMatchedText`) | [média] |
| Command Mode (`lens`) | Seleciona texto e dita uma instrução. `POST /llm/command_mode {full_text, selected_text, instruction}` e roteador `/llm/command_mode_route`. Também "ask Perplexity" | [alta] |
| Instruct / "voice action mode" | Agente com tools `instruct`, `transform`, `paste`, `end_session`, `show_in_chat`, `update_settings`, `query_user_local_data`, `modelIsUnsure`. Classificador (gpt-5.5) e executor (Claude Haiku). Histórico em `InstructHistory.toolCalls` | [alta] |
| Polish / Transforms | Reescreve texto existente com prompts do usuário (`polish_prompt_1..9`, `polishInstructions`, `autoPolishAfterDictation`), via `/api/v1/transform/apply/stream` (streaming). Inclui "Translate to any language" | [alta] |
| Tradução | Polish para tradução e tradução ao vivo de transcrições de reunião (Beta) | [média] |
| Ajustes no cliente | `matchCasingSpacingAndPunctuation`: espaço inicial e final, caixa da primeira letra conforme o texto antes do cursor, nomes próprios. Expansão de **snippets** e substituições (`replacementMap`, snippets rich-text HTML). Assinatura de e-mail | [alta] |

- **Prompts visíveis no cliente** (resumo, sem cópia literal):
  1. Rotulador de links copiados (Gemini): gera "app" e "título curto" sem redundância.
  2. Classificador de declarações de preferência de voz: separa "transforms" de "voice_preference".
  3. System prompt do "Flow voice action mode": responder só com tool calls, encadear ferramentas, `end_session` obrigatório no fim, `paste` insere exatamente o texto devolvido.
  4. Assistente do notetaker: responder sobre as notas e transcrições da reunião.
- **O prompt de formatação do ditado não está no cliente.** Ele fica no servidor.

---

## 6. Consciência de contexto

### 6.1 O que o helper coleta via UI Automation [alta]

- **App e janela ativos**: `GetForegroundWindow`, `GetWindowTextW` e `SetWinEventHook` (`AppChangeMonitor`), resultando em `appName`, `bundleId` (nome do exe no Windows), `windowTitle`.
- **URL do navegador**: lida do elemento "Address bar" via UIA, com retry em erros COM transitórios. A flag `skip-url-search` desliga.
- **Campo focado**: `TextPattern`, com fallback para `ValuePattern` e depois para `IAccessible` legado. Gera `contents`, `selectedText`, `beforeText`, `afterText`. Timeout de 1 s. **Campos de senha devolvem vazio.**
- **Texto selecionado**: além do UIA, existe `GetSelectedTextViaCopy` (simula Ctrl+C e lê o clipboard).
- **Texto próximo / "nomes na tela"**: `nearestTexts` (caminha a árvore UIA ao redor do foco) e dump HTML da árvore (`AccessibilityTreeHTML`/`axHTML`). No main, isso vira `axParsedWords`, que alimentam `DynamicVocabulary.screen_content_ax` para o ASR acertar nomes próprios.
- **IDEs e terminais**: nomes de arquivos e variáveis do Cursor/VS Code (`vsCodeFileNames`, `vsCodeVariableNames`; "variable recognition", "file tagging") e detecção de agentes CLI (`claude`, `codex`, `gemini`, `cursor-agent`, `aider`, `opencode`…).
- **OCR de screenshot**: `/llm/ocr` extrai nomes próprios. Desligado por padrão (`shouldOCRScreenCapture:false`).
- **Conversa**: `conversationId` e `participants` (ex.: chat no Slack) para tone matching.

### 6.2 Privacidade [alta]

- `useAxContext`: liga ou desliga o envio de contexto da tela.
- "Privacy mode" / "Don't use my data for training" e `shareUsageData`.
- `localDataPolicy ∈ store_normally | delete_after_24h | never_store`.
- `cloudSync`, gating HIPAA (`hipaa-cloud-sync-gating`, BAA em `/api/v1/user/hipaa-baa`).
- "Focus mode", que bloqueia apps e URLs (`focusModeBlockedApps`).
- `app-deny-list-enforcement` e `AppDictationBlocked`.
- Política para o próprio Flow: no Windows o app não lê o textbox de si mesmo.

---

## 7. Inserção de texto [alta]

Fluxo no helper (`PasteText`):

1. **Snapshot do clipboard**, preservando todos os formatos (`FormatsToRestore`/`FormatsToIgnore`).
2. Grava texto + HTML com **renderização atrasada** (`DelayedClipboardManager`): os dados só são entregues quando o app alvo lê o clipboard, e isso mostra se o paste foi consumido. Registra um formato próprio `WisprClipboard` e marca o conteúdo como excluído do histórico do clipboard (`ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory=0`).
3. **Envia Ctrl+V via `SendInput`**. Variantes: `Shift+Insert` (flag `shift-insert`) e `remote-viewer-paste` para RDP/Citrix.
4. **Restaura o clipboard** após cerca de 50 ms, a menos que ele tenha mudado no meio. A flag `disable-clipboard-restore` desliga a restauração.
5. Se o clipboard não foi lido dentro do timeout, conclui que houve falha ("Clipboard not read within timeout"), reporta `PasteOutcome` e mostra a notificação `failed-paste-notification`. O usuário pode então "colar o último" com Shift+Alt+Z.

Verificações e peculiaridades:
- Antes de colar: modificadores ainda pressionados, troca de foco desde o início do ditado (`StoreFocusedAppAndElement`/`FocusStoredAppAndElement` devolvem o foco) e **UIPI** (não dá para colar em apps elevados se o Flow não for elevado).
- **Verificação de inserção**: `DictatedTextVerification`/`GetDictatedTextPosition` → `verified | verified_before_after | not_found`.
- **Observação pós-colagem**: `EditTextManager v2` e `TextChangedEventHandler` acompanham o campo por até cerca de 60 s e reportam `UpdateEditedText` (base do auto-aprendizado, §8.1). O motivo de término é gravado (mensagem enviada, undo, próximo ditado).
- `ValuePattern.SetValue` direto só é usado em casos especiais, como o chat de consentimento do Google Meet.
- "Press Enter" por voz (`pressEnterCommandEnabled`) e "stacked messages".

---

## 8. Funcionalidades e modelo de dados

### 8.1 Dicionário e auto-aprendizado [alta]

- **Tabela `Dictionary`**: `phrase`, `replacement` (+ `replacementHtml`), `teamDictionaryId` (UUID zero = pessoal), `frequencyUsed`, `remoteFrequencyUsed`, `lastUsed`, `manualEntry`, `source`, `observedSource`, `isSnippet`, `isStarred`, `isDeleted`. Chave única `(phrase, teamDictionaryId)`.
- **Ciclo de auto-aprendizado**:
  1. Cola o texto.
  2. O helper observa as edições do usuário no campo.
  3. O cliente diffa o texto colado contra o editado (`diff-match-patch`, `editDistanceToDictated`, `editedTextStatus`/`editedTextAttempts`).
  4. Envia as palavras candidatas a `/llm/extract_edited_words`, e o servidor devolve `accepted_candidates`.
  5. As aceitas entram no dicionário ("Flow learned this word automatically"), conforme a preferência `shouldAutoLearnWords`.
- Uma lista de stopwords é baixada de `wispr-flow-cdn.s3…/dictionary_stopwords.json`.
- Também extrai palavras do texto do campo via `/llm/extract_asr_words`.
- Sincronização: `/api/v1/dictionary/personal|team|shared` e flag `department-scoped-dictionary`.

### 8.2 Snippets [alta]

- São linhas `Dictionary` com `isSnippet=1`: frase-gatilho → expansão (texto ou rich HTML).
- São enviados ao servidor em `Replacements.snippets_*` e também expandidos no cliente.

### 8.3 Histórico, estatísticas e compartilhamento [alta]

**Tabela `History`** (uma linha por ditado):
- **Texto em várias versões**: `asrText`, `formattedText`, `serverFinalizedText`, `pastedText`, `toneMatchedText`, `editedText`/`editedTextUnbounded`.
- **Mídia e contexto**: `audio`, `opusChunks`, `screenshot`, `axText`, `axHTML`, `textboxContents`, `app`, `url`, `micDevice`, `conversationId`.
- **Telemetria de qualidade**:
  - Divergência de formatação: `formattingDivergenceScore`.
  - Fallback de ASR e formatação: `default/fallback*Text`, `usedFallbackAsr`/`usedFallbackFormatting`, `fallbackLevel`.
  - ASR externo: `calledExternalAsr`, `transcriptOrigin`.
  - Idioma e confiança: `averageLogProb`, `detectedLanguage`.
- **Métricas**: `duration`, `speechDuration`, `numWords`, `e2eLatency`, `clientNetworkLatency`, `numWordsCorrected`, `numDictionaryReplacements`.
- **Feedback**: `shareType` (yes/feedback/no), `hasRevertedAI`, `desiredAsr`/`desiredFormatted`.
- Índices voltados para estatísticas por app (`idx_history_per_app_stats`) e para tone matching (`idx_editedtextstatus_conversationid_timestamp_app_url`).

**Estatísticas e sincronização**:
- `/history/upload` e `/history/stats`.
- Insights: heatmap e WPM.
- `UsageOutbox`: métricas sem texto, com retry.
- "Voice profile": persona, palavra mais usada, palavra mais removida.

### 8.4 Notes, Scratchpad e Tasks [alta]

- `Notes`, `NoteVersions` (cada transformação de IA vira uma versão) e `NoteImages`, com upload S3 via URL pré-assinada.
- `Todos` + `Automations` (`send_email`, `add_calendar`).
- Sincronização: `/api/v1/notes/sync`, `/api/v1/todos/sync` e WebSocket `/api/v1/sync/ws` (estados `AUTHENTICATING → REPLAYING → ACTIVE`, com watermark `lastSeq`).

### 8.5 Reuniões / Notetaker [alta]

- **Captura**: dois grafos de áudio, mic e sistema (`media:meetingMicChunk` e `media:meetingSystemChunk`). No Windows, o áudio do sistema vem por loopback WASAPI. A codificação é Ogg/Opus incremental em worker, e a transcrição ao vivo é salva em NDJSON local (`live.ndjson`/`refined.ndjson`).
- **Processamento**: refine no servidor com Soniox.
- **Detecção de reuniões** no helper: janelas e abas de Meet, Teams, Zoom e Slack Huddle, estado de mute, falante ativo e fim de chamada. O helper também posta automaticamente a mensagem de consentimento no chat.
- **Dados**: tabelas `Meetings` (mais de 50 migrations: `speakerMap`, `refineStatus`, upload por etapas, `shareSlug`, `orgInsights`), `CalendarEvents` (com "pre-read" gerado cerca de 22 h antes), `Folders`, `SharedNotes`, `NotetakerChats*` e `TranscriptCorrections`.
- **Importação** de Granola e Otter.

### 8.6 Banco local: resumo do schema (`flow.sqlite`, SQLite sem criptografia) [alta]

- **Ditado**: `History`, `Dictionary`, `Polish`, `InstructHistory`, `InstructChatSession`, `UserContext`, `UserVoicePreferences`, `FlowLensHistory`.
- **Produtividade**: `Notes`, `NoteVersions`, `NoteImages`, `Links`, `Todos`, `Automations`.
- **Reuniões**: `Meetings`, `MeetingVersions`, `TranscriptCorrections`, `CalendarEvents`, `Folders`, `FolderMeetings`, `SharedNotes`, `NotetakerChats`, `NotetakerChatMessages`, `NotetakerChatAgentStates`, `GranolaImportRun`, `GranolaTranscriptQueue`.
- **Infraestrutura**: `RemoteNotifications`, `UsageOutbox`.
- **Padrão "outbox"**: quase todas as tabelas têm `needsUploading`/`synced`/`*PendingPush`, com índices parciais `WHERE needsUploading=1`. As migrations são executadas por umzug (`resources/migrations`). Há migrations "heal" e "reheal" que corrigem esquemas inconsistentes.
- **Ferramentas de dev**: `ax-inspect*.mjs` lê o `flow.sqlite` read-only (`node:sqlite`) e logs JSONL de debug (`paste-formatting-debug`, `textbox-context-debug`, `insertion-verification-debug`, `dictation-event-debug`, `edited-text-debug` etc.). Gera relatórios HTML ou um servidor em `127.0.0.1:4599`.

### 8.7 Extensões, agentes e MCP [alta]

- **Extensões**: cada uma roda em `utilityProcess.fork(extensionBootstrap.js)`, com `data.db` sqlite próprio e o protocolo `wispr-extension://`. A API de mensagens inclui:
  - Ditado: `registerDictationRoute`, `startPTTDictationWithRoute`, `dictationCompletedModifierCallback`.
  - Entrada e contexto: `registerKeybind`, `getTextBoxInfo`, `subscribeAccessibilityTree`, `captureScreenshot`.
  - UI: `createPanel`, `registerHubPage`, `registerStatusBubble`, `registerDynamicIsland`, `showNotification`.
  - Execução e áudio: `spawnProcess`, `runTerminalCommand`, `startAudioStream`, `playAudioChunk`.
  - Agentes e integrações: `agentStart`, `agentRegisterTool`, `executeComposioTool` (Composio).
  - Dados: `getCalendarEvents`, `getNotes`, `completion` (LLM via backend).
- **Agentes**: o main lança o **CLI do Claude Code** com `--input-format stream-json --output-format stream-json --include-partial-messages --model … --dangerously-skip-permissions [--resume] --mcp-config <tmp>.json`. Em seguida, parseia os eventos `content_block_delta`/`tool_use`.
- **`agentToolBridge.js`**: servidor **MCP stdio** (JSON-RPC 2.0, `protocolVersion 2024-11-05`, nome `wispr-extension-tools`) que implementa `initialize`, `tools/list` e `tools/call`.
  - Ele lê as definições de ferramentas de `AGENT_TOOLS_FILE`.
  - Encaminha cada `tools/call` para o main por um socket local (`AGENT_BRIDGE_SOCKET`, JSON por linha `{type:"call", requestId, toolName, arguments}`).
  - Na prática, expõe as tools registradas pelas extensões ao agente.
- **MCP do produto**: "Notetaker MCP connections" (`/api/v1/user/mcp_connection`), para usar as notas em Claude, ChatGPT etc. [média].

### 8.8 Feature flags [alta]

- **PostHog** (`posthog-node`; hosts `us.i.posthog.com`, `eu.i.posthog.com` e proxy `ph.wisprflow.ai`). O cache local tem buckets `anonymous`/`identified`.
- Cerca de 230 flags kebab-case, repassadas ao helper via `UpdateFeatureFlags`. Exemplos: `grpc-http-race`, `use-opus`, `use-msgpack`, `stream-text`, `grpc-geo`, `edge-proxy`, `use-candidate-asr`, `instruct-mode-experiment`, `rich-text-snippets`, `jabra-wear-detection`, `notetaker-windows`, `extension-system`.
- Payloads de flag também carregam parâmetros, como taxas de amostragem do Sentry e modelos do Instruct.

---

## 9. Autenticação, planos, atualizador e telemetria

### 9.1 Login [alta]

- **Fluxo tipo "device code"**:
  1. O app gera um `randomUUID` (o device code) e abre o navegador em `https://wisprflow.ai/login?device_code=…&auto_signin=…[&workos_capable=true]`.
  2. Espera a conclusão por **SSE** e, em paralelo, por **polling** com backoff exponencial (`pollDeviceCode`, de 2 s até 30 s).
  3. Recebe `access_token` + `refresh_token`.
- **Deep link `wispr-flow://`**: registrado com `setAsDefaultProtocolClient` + `requestSingleInstanceLock`; no Windows, o link chega via `second-instance`/argv. Rotas: `auth/transfer/success`, `billing/success|cancel`, `linkedin/connect/*`, `open`.
- **Provedores de identidade**: Supabase Auth (`*.supabase.co`) e WorkOS (SSO/enterprise). Há migração de sessão em `/api/v1/auth/sessions/migrate`. Credenciais são cifradas com `safeStorage`, que usa DPAPI no Windows [média].

### 9.2 Planos e pagamento [alta]

- Stripe via backend: `/api/v1/payment/create-checkout-session`, `customer-portal`, `switch-plan`, `pricing/by-ip|by-currency`.
- Limite semanal de palavras no plano free (`WeeklyWordsLimitReached`), trial, plano de estudante, referral, Enterprise (convites, domínio, consentimento, centros de custo).

### 9.3 Atualizador [alta]

- Squirrel.Windows (`electron-squirrel-startup`, `@electron-forge/maker-squirrel`) com `autoUpdater.setFeedURL`. O feed fica em `https://dl.wisprflow.com/<canal>/<platform>/<arch>` (`RELEASES.json` no mac).
- Canais: `wispr-flow`, `wispr-flow-beta` (para e-mails internos) e `wispr-flow-override` (fixar versão).
- O publisher do Forge é **S3** (`@electron-forge/publisher-s3`).
- O app só relança para atualizar quando está "quieto" (`isQuietForRelaunch`), ou seja, sem ditado ou gravação em andamento.

### 9.4 Telemetria [alta]

- **Sentry**:
  - Electron: dois DSNs `*.ingest.sentry.io` embutidos (valores omitidos).
  - Helper: Sentry .NET + sentry-native, com o DSN passado em tempo de execução pelo main.
  - Tracing propagado até `api.wisprflow.ai`, com `sentryTrace` e `sentryBaggage` também no envelope de IPC do helper.
- **PostHog**: analytics e flags.
- **Segment**: `api.segment.io`/`cdn.segment.com`, com write key passado ao helper.
- Algumas menções a Amplitude.
- `electron-log` local e envio de logs pelo suporte.
- **Segredos embutidos no bundle** (valores **omitidos**): anon key JWT do Supabase, uma string com formato de API key do Baseten, chaves de projeto PostHog/Segment e DSNs do Sentry. As chaves de Baseten e Supabase servem para acesso direto do cliente à inferência e à autenticação. Isso é um risco que vale **não** replicar: use tokens de sessão curtos emitidos pelo seu backend.
- **Ferramentas de dev embarcadas** (dependências de dev inclusas): Braintrust + OpenAI SDK num chunk de *eval server* local (`EVAL_SERVER_PORT 8722`, `311.js`), usadas para avaliar o Instruct mode.

---

## 10. O que vale replicar e limitações

### 10.1 Ideias boas para copiar

1. **Helper nativo separado**: captura de teclado, UI Automation, clipboard e paste ficam num processo nativo pequeno (C#/Swift) que fala com o Electron por **stdin/stdout JSON delimitado**, com o contrato gerado a partir de um único JSON Schema (quicktype → TS/Swift/C#). Watchdog e relançamento com backoff.
2. **Streaming de áudio durante a fala** (PCM 16 kHz mono, chunks de 40 ms, sem AEC/NS/AGC) num gRPC bidirecional com `Init → Context → Payload* → Commit`. O servidor transcreve e formata incrementalmente, então a latência após soltar a tecla fica mínima.
3. **Contexto como vocabulário dinâmico**: palavras da tela (árvore AX), nomes de arquivos e variáveis, dicionário (starred primeiro), nome do usuário e texto antes e depois do cursor viram *bias* do ASR e do formatador. Isso resolve nomes próprios.
4. **Estilo por categoria de app** (pessoal, trabalho, e-mail, outro) com classificação local por bundle/URL, mais `editing_strength`.
5. **Corrida gRPC × HTTP** com heartbeat, seleção de servidor por latência, host configurável remotamente e telemetria de transporte (proxy, certificados). Muito robusto em redes corporativas.
6. **Paste com renderização atrasada do clipboard**: detecta se o app realmente leu o clipboard, restaura o conteúdo anterior e o exclui do histórico do Windows. Também mascara a tecla Win para o menu Iniciar não abrir.
7. **Ciclo de aprendizado**: observar a edição pós-colagem → diff → LLM valida as palavras → dicionário. O mesmo dado alimenta tone matching e métricas de qualidade (edit distance, revert AI).
8. **Ajustes finais no cliente**: espaço inicial e caixa conforme o texto antes do cursor; expansão de snippets; colar HTML para listas.
9. **Banco local como outbox** (flags `needsUploading` + índices parciais + migrations umzug) e sincronização por WebSocket com replay a partir de um watermark.
10. **Extensões isoladas** em `utilityProcess` e ferramentas expostas a um agente via um servidor MCP stdio mínimo (`agentToolBridge`).

### 10.2 Limitações observadas

- **Sem modo offline nem modelo local**: tudo depende do backend (ASR e LLM na nuvem).
- **Privacidade**: o app guarda localmente o áudio, screenshots, a árvore AX e o conteúdo do campo, num SQLite sem criptografia. Por padrão, envia o contexto da tela ao servidor.
- **Preload sem allow-list de canais IPC**, e chaves de serviços embutidas no bundle.
- **Inserção via clipboard + Ctrl+V** é frágil: UIPI e apps elevados, foco trocado, apps que não leem o clipboard, RDP. Há muitas flags e heurísticas para contornar.
- **Complexidade enorme**: cerca de 230 flags, 175 migrations, um bundle main de 10 MB e um subsistema de reuniões muito acoplado.
- **No Windows o "bundleId" é o nome do executável**, e o próprio app pula o contexto de textbox no Flow por ser pouco confiável. A qualidade da UIA varia por app.

---

### Apêndice A: arquivos e identificadores-chave

- `.webpack/main/index.js`:
  - Transcrição: `flow_api.v1.*`, `TranscriptionService`, `serializeFlowRequest`, `startParallelHttpFallback`, `HEARTBEAT_TIMEOUT_MS`.
  - Clientes e hosts: `AriaWebClient`, `/llm/*`, `/api/v1/*`, `inference.wisprflow.com`, `dictation_url.txt`.
  - Inserção e backtrack: `matchCasingSpacingAndPunctuation`, lista de backtrack (`scratch that`, `actually`, `i mean`…).
  - Login, atualizador e helper: `setAsDefaultProtocolClient("wispr-flow")`, `/login?device_code`, `dl.wisprflow.com`, resolução do caminho de `Wispr Flow Helper.exe`, `escapeMessage`/`unescapeMessage`.
  - Agentes: `setupToolBridge`, `--mcp-config`.
- `.webpack/main/agentToolBridge.js`: servidor MCP stdio.
- `.webpack/main/*opusEncoder.worker.js`: Ogg/Opus de reuniões.
- `.webpack/main/42d0…node`, `c085…node`: stubs do `win-ca` (crypt32).
- `.webpack/renderer/hub/index.js`: AudioWorklet `recorder-processor`, `dictation:audioChunk`.
- `.webpack/renderer/*/preload.js`: `window.electron`, `window.zubridge`.
- `resources/Release/Wispr Flow Helper.exe`: `IPCClient`, `DelayedClipboardManager`, `VolumeManager`, `WisprFlowHelper.Uia.*`, `CoreAudioMicrophoneActivitySource`.
- `resources/migrations/*.js`: schema do `flow.sqlite`.
- `resources/ax-inspect*.mjs`: inspetor de dev do DB e dos logs.
- Rascunhos de análise: `D:/Projetos/Wisper/analysis/scratch-helper/` (dumps de strings do helper) e `D:/Projetos/Wisper/analysis/scratch-main/` (scripts de extração).
