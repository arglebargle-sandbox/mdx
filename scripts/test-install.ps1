# Run in a fresh Windows PowerShell or pwsh process. No network or user registry access.
$ErrorActionPreference = 'Stop'
$installer = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'install.ps1') -Raw
$root = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
$dir = Join-Path $root 'mdx'
$exe = Join-Path $dir 'mdx.exe'
$originalLocalAppData = $env:LOCALAPPDATA

# Stub the release and the registry, but use real files for downloads and replacement.
function Invoke-RestMethod {
    param($Uri, [switch]$UseBasicParsing)
    if ($scenario -eq 'api') { throw 'network error' }
    if ($scenario -eq 'limited') { return [pscustomobject]@{ message = 'API rate limit exceeded' } }
    if ($scenario -eq 'missing') { return [pscustomobject]@{ assets = @() } }
    $asset = [pscustomobject]@{
        name = 'mdx-windows-x86_64.exe'
        browser_download_url = 'https://example.invalid/mdx'
        size = 4
    }
    if ($scenario -eq 'invalid') { $asset.size = 0 }
    [pscustomobject]@{ assets = @($asset) }
}

function Invoke-WebRequest {
    param($Uri, $OutFile, [switch]$UseBasicParsing)
    if ($OutFile -eq $exe) { throw 'Installer overwrote destination directly' }
    [IO.File]::WriteAllText($OutFile, $payload)
    if ($scenario -eq 'interrupted') { throw 'connection dropped' }
}

function Get-Item {
    param($LiteralPath)
    if ($LiteralPath -ne 'HKCU:\Environment') { throw "Unexpected read: $LiteralPath" }
    $key = [pscustomobject]@{}
    $key | Add-Member ScriptMethod GetValue {
        param($name, $default, $options)
        if ($name -ne 'Path' -or $options -ne 'DoNotExpandEnvironmentNames') { throw 'Expected raw PATH' }
        $script:rawPath
    }
    $key | Add-Member ScriptMethod GetValueKind {
        if ($null -eq $script:rawPath) { throw 'Missing PATH has no registry type' }
        $script:kind
    }
    $key | Add-Member ScriptMethod Dispose {}
    $key
}

function Set-ItemProperty {
    param($LiteralPath, $Name, $Value, $Type)
    if ($LiteralPath -ne 'HKCU:\Environment' -or $Name -ne 'Path' -or $Type -ne $script:kind) {
        throw 'Unexpected registry write'
    }
    $script:rawPath = $Value
    $script:writes++
}

# Exercise the notification fallback without sending messages to desktop applications.
function Add-Type { throw 'No desktop in test' }

function Test-InstallFailure($scenario, $pattern) {
    $ErrorActionPreference = 'Continue'
    $failure = $null
    try { $installer | Invoke-Expression 6>$null } catch { $failure = $_ }
    if ($ErrorActionPreference -ne 'Continue') { throw 'Installer changed caller preferences' }
    $ErrorActionPreference = 'Stop'
    if (!$failure -or $failure.Exception.Message -notmatch $pattern) {
        throw "Expected $scenario failure, got $failure"
    }
    if ([IO.File]::ReadAllText($exe) -cne 'good' -or [IO.Directory]::GetFiles($dir).Length -ne 1) {
        throw "Lost original binary or left a partial download after $scenario"
    }
    if ($script:writes -ne 1) { throw "Changed PATH after $scenario failure" }
}

try {
    $env:LOCALAPPDATA = $root
    $scenario = 'fresh'
    $payload = 'good'
    $original = '%LOCALAPPDATA%\mdx-other;%JAVA_HOME%\bin'
    $script:rawPath = $original
    $script:kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
    $script:writes = 0
    $messages = $installer | Invoke-Expression 3>&1 6>&1
    $success = @($messages | Where-Object {
        $_ -is [System.Management.Automation.InformationRecord] -and $_.MessageData.ForegroundColor -eq 'Green'
    })
    if ($success.Count -ne 2 -or $success[0].MessageData.Message[0] -ne [char]0x2713 -or
        $success[1].MessageData.Message[0] -ne [char]0x2713) {
        throw 'Missing green success check marks'
    }
    if ($script:rawPath -cne "$original;$dir" -or $script:writes -ne 1) {
        throw 'Installer changed existing PATH entries or skipped a required append'
    }

    $payload = 'ab'
    Test-InstallFailure 'api' 'network error'
    Test-InstallFailure 'limited' 'rate limit exceeded'
    Test-InstallFailure 'missing' 'Could not find Windows binary'
    Test-InstallFailure 'invalid' 'invalid Windows binary size'
    Test-InstallFailure 'interrupted' 'connection dropped'
    Test-InstallFailure 'truncated' 'size mismatch'

    $payload = 'next'
    $lock = [IO.File]::OpenRead($exe)
    try { Test-InstallFailure 'locked' 'Replace' } finally { $lock.Dispose() }

    $script:rawPath = '"%LOCALAPPDATA%\MDX\";%JAVA_HOME%\bin'
    $installer | Invoke-Expression 6>$null
    if ([IO.File]::ReadAllText($exe) -cne 'next' -or $script:writes -ne 1) {
        throw 'Upgrade failed or duplicated a PATH entry'
    }

    $script:rawPath = $null
    $installer | Invoke-Expression 3>$null 6>$null
    if ($script:rawPath -cne $dir) { throw 'Unexpected initial PATH' }

    $script:kind = [Microsoft.Win32.RegistryValueKind]::String
    $script:rawPath = '%LOCALAPPDATA%\mdx;'
    $installer | Invoke-Expression 3>$null 6>$null
    if ($script:rawPath -cne "%LOCALAPPDATA%\mdx;$dir") { throw 'Changed literal PATH semantics' }
    Write-Host "Installer checks passed on PowerShell $($PSVersionTable.PSVersion)"
} finally {
    $env:LOCALAPPDATA = $originalLocalAppData
    [IO.File]::Delete($exe)
    if ([IO.Directory]::Exists($dir)) { [IO.Directory]::Delete($dir) }
    if ([IO.Directory]::Exists($root)) { [IO.Directory]::Delete($root) }
}
