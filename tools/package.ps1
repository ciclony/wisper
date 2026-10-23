# Gera dist\Wisper-Setup-<versão>.exe: o próprio wisper.exe, que ao rodar com "setup" no
# nome se instala para o usuário (sem administrador) e abre o app. Veja src\install.rs.
$ErrorActionPreference = 'Stop'
$app = Split-Path $PSScriptRoot -Parent
Push-Location $app
try {
    # Motor Whisper Vulkan (AMD/Intel), embutido no exe pelo build.rs.
    # Gerado por .github/workflows/whisper-vulkan.yml; a tag acompanha WHISPER_RELEASE em src\local.rs.
    $vk = 'target\engines\whisper-vulkan-x64.zip'
    if (-not (Test-Path $vk)) {
        gh release download whisper-vulkan-b5454 -R ciclony/wisper -p whisper-vulkan-x64.zip -D target\engines
        if ($LASTEXITCODE -ne 0) { throw "falha ao baixar o motor Vulkan (gh release download)" }
    }
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "falha na compilação" }
    $version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
    New-Item -ItemType Directory -Force dist | Out-Null
    $setup = "dist\Wisper-Setup-$version.exe"
    Copy-Item target\release\wisper.exe $setup -Force
    $hash = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower()
    "$hash  Wisper-Setup-$version.exe" | Out-File "$setup.sha256" -Encoding ascii
    $mb = [math]::Round((Get-Item $setup).Length / 1MB, 1)
    Write-Output "$setup ($mb MB)"
    Write-Output "SHA-256: $hash"
} finally {
    Pop-Location
}
