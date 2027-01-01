# Builds openlink with the tools in .\tools. Installs nothing: no SteamVR driver, no headset app.
#   .\build-openlink.ps1 [-Part pc|quest|test|all]
param([ValidateSet('pc','quest','test','all')][string]$Part = 'all')
$ErrorActionPreference = 'Stop'
$t = Join-Path $PSScriptRoot 'tools'
$env:ANDROID_HOME = "$t\sdk"
$env:ANDROID_NDK_HOME = "$t\sdk\ndk\30.0.16248370"
$env:JAVA_HOME = "$t\jdk"
$env:OPENLINK_KEYSTORE = "$t\signing\debug.keystore"   # keep it: updates to the headset app need the same key
$env:VULKAN_SDK = ''
$env:PATH = "$env:ANDROID_NDK_HOME\shader-tools\windows-x86_64;$t\cargo\bin;$env:JAVA_HOME\bin;$env:PATH"
Push-Location "$PSScriptRoot\openlink"
try {
    if ($Part -in 'pc','all') {
        cargo build --release --locked -p openlink-server -p openlink-driver -p openlink-client
        if ($LASTEXITCODE) { throw 'PC build failed' }
    }
    if ($Part -in 'test','all') {
        cargo test --locked --workspace
        if ($LASTEXITCODE) { throw 'tests failed' }
    }
    if ($Part -in 'quest','all') { & .\scripts\build-quest.ps1 }
} finally { Pop-Location }
