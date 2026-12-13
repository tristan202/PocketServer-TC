# Builds bin\PocketServer.wfx64, bin\tcplugintest.exe and the install zip bin\PocketServer-<version>.zip.
param([string]$Version = '1.0.0', [string]$Fpc = 'C:\lazarus\fpc\3.2.2\bin\x86_64-win64\fpc.exe')
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
  New-Item -ItemType Directory -Force lib, bin | Out-Null
  # FPC's own resource compiler: windres needs a C preprocessor and breaks on spaces in the path
  $fpcres = Join-Path (Split-Path $Fpc) 'fpcres.exe'
  & $fpcres src\version.rc -o src\version.res -of res
  if ($LASTEXITCODE -ne 0) { throw 'resource build failed' }
  & $fpcres src\icons.rc -o src\icons.res -of res
  if ($LASTEXITCODE -ne 0) { throw 'resource build failed' }
  & $Fpc -Mobjfpc -Sh -O2 -Fusrc -FUlib -FEbin '-oPocketServer.wfx64' src\PocketServer.lpr
  if ($LASTEXITCODE -ne 0) { throw 'plugin build failed' }
  & $Fpc -Mobjfpc -Sh -Fusrc -FUlib -FEbin tests\tcplugintest.lpr
  if ($LASTEXITCODE -ne 0) { throw 'test build failed' }
  # Total Commander installs a plugin when this zip is opened in it
  Compress-Archive -Force -Path bin\PocketServer.wfx64, pluginst.inf -DestinationPath "bin\PocketServer-$Version.zip"
} finally { Pop-Location }
