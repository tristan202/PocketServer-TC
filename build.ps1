# Builds bin\PocketServer.wfx64 and the install zip bin\PocketServer-<version>.zip (the version is Cargo.toml's).
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
  cargo build --release --locked
  if ($LASTEXITCODE -ne 0) { throw 'build failed' }
  $version = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "([^"]+)"').Groups[1].Value
  New-Item -ItemType Directory -Force bin | Out-Null
  Copy-Item -Force target\release\pocketserver.dll bin\PocketServer.wfx64
  # Total Commander installs a plugin when this zip is opened in it
  Compress-Archive -Force -Path bin\PocketServer.wfx64, pluginst.inf -DestinationPath "bin\PocketServer-$version.zip"
} finally { Pop-Location }
