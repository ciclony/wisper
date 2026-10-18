# Gera longo.wav: ditado de ~1 minuto com pausas (vira vários trechos no streaming)
# e uma autocorreção logo depois de uma pausa, para testar a formatação durante a fala.
# Texto simples com pausas (o SSML faz a voz Maria pronunciar errado palavras com "ã").
Add-Type -AssemblyName System.Speech
$dir = $PSScriptRoot
$parts = @(
  "mano, deixa eu te contar como ficou o projeto essa semana. a gente terminou a parte de transcrição durante a fala e agora o texto fica pronto quase na hora que eu solto a tecla.",
  "além disso eu coloquei compressão opus nos áudios, então vai bem menos dado para a nuvem, umas dez vezes menos do que antes.",
  "a reunião com o pessoal ficou marcada para amanhã às duas da tarde.",
  "não, quer dizer, para quinta-feira às duas da tarde, porque amanhã eu não consigo.",
  "hum, também quero testar o modelo local menor, o gemma e dois b, que é bem mais leve e roda até em placa de vídeo mais fraca, tipo, oito vezes mais rápido.",
  "e por último, preciso lembrar de mandar o relatório para o joão até sexta, senão ele vai ficar no meu pé, tá ligado?"
)
$pb = New-Object System.Speech.Synthesis.PromptBuilder([System.Globalization.CultureInfo]::GetCultureInfo("pt-BR"))
foreach ($p in $parts) { $pb.AppendText($p); $pb.AppendBreak([TimeSpan]::FromMilliseconds(900)) }
$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
$s.SelectVoice("Microsoft Maria Desktop")
$fmt = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono)
$s.SetOutputToWaveFile("$dir\longo.wav", $fmt)
$s.Speak($pb)
$s.Dispose()
