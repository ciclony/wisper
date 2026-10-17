Add-Type -AssemblyName System.Speech
$dir = $PSScriptRoot
foreach ($line in Get-Content "$dir\frases.txt" -Encoding UTF8) {
  $parts = $line.Split("|", 2)
  $s = New-Object System.Speech.Synthesis.SpeechSynthesizer
  $s.SelectVoice("Microsoft Maria Desktop")
  $fmt = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono)
  $s.SetOutputToWaveFile("$dir\$($parts[0]).wav", $fmt)
  $s.Speak($parts[1]); $s.Dispose()
}
