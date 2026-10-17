param([string]$Out, [int]$Seconds = 9, [string]$Initial = "Inicio:", [switch]$SelectAll)
Add-Type -AssemblyName System.Windows.Forms
[System.Windows.Forms.Clipboard]::SetText("conteudo original do usuario")
$f = New-Object System.Windows.Forms.Form
$f.Text = "Wisper teste de insercao"; $f.Width = 600; $f.Height = 200; $f.TopMost = $true
$t = New-Object System.Windows.Forms.TextBox
$t.Multiline = $true; $t.Dock = "Fill"; $t.Text = $Initial; $f.Controls.Add($t)
$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = $Seconds * 1000
$timer.Add_Tick({ Set-Content -Path $Out -Value $t.Text -Encoding UTF8; $f.Close() })
$f.Add_Shown({ $f.Activate(); $t.Focus(); if ($SelectAll) { $t.SelectAll() } else { $t.SelectionStart = $t.Text.Length }; $timer.Start() })
[System.Windows.Forms.Application]::Run($f)
