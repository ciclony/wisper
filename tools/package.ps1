# Gera dist\Wisper-Setup-<versão>.exe: o próprio wisper.exe, que ao rodar com "setup" no
# nome se instala para o usuário (sem administrador) e abre o app. Veja src\install.rs.
$ErrorActionPreference = 'Stop'
$app = Split-Path $PSScriptRoot -Parent
Push-Location $app
try {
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
