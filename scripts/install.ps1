# MDX installer for Windows
# Usage: iwr -useb https://raw.githubusercontent.com/michiel/mdx/main/scripts/install.ps1 | iex

# Keep preferences and variables local even when the caller pipes this script to iex.
& {
    $ErrorActionPreference = 'Stop'
    Write-Host "Downloading latest mdx release for Windows..." -ForegroundColor Cyan

    $latestUrl = "https://api.github.com/repos/michiel/mdx/releases/latest"
    try {
        $release = Invoke-RestMethod -UseBasicParsing -Uri $latestUrl
    } catch {
        throw "Could not fetch latest release information: $($_.Exception.Message)"
    }
    if ($release.PSObject.Properties['message']) {
        throw "GitHub API error: $($release.message)"
    }

    $asset = $release.assets | Where-Object { $_.name -eq "mdx-windows-x86_64.exe" }
    if (-not $asset) {
        throw "Could not find Windows binary in latest release"
    }
    $expectedSize = [long]$asset.size
    if ($expectedSize -le 0) {
        throw "Missing or invalid Windows binary size in latest release"
    }

    $installDir = Join-Path $env:LOCALAPPDATA 'mdx'
    $installPath = Join-Path $installDir 'mdx.exe'
    [void][IO.Directory]::CreateDirectory($installDir)

    # Stage on the same volume. Windows PowerShell can silently accept a short response.
    $tempPath = Join-Path $installDir ([IO.Path]::GetRandomFileName())
    Write-Host "Downloading from: $($asset.browser_download_url)" -ForegroundColor Gray
    try {
        Invoke-WebRequest -UseBasicParsing -Uri $asset.browser_download_url -OutFile $tempPath
        $size = [IO.FileInfo]::new($tempPath).Length
        if ($size -ne $expectedSize) {
            throw "Download size mismatch: expected $expectedSize bytes, received $size"
        }

        if ([IO.File]::Exists($installPath)) {
            # PowerShell converts $null to an empty string for the backup filename.
            [IO.File]::Replace($tempPath, $installPath, [NullString]::Value)
        } else {
            [IO.File]::Move($tempPath, $installPath)
        }
    } finally {
        [IO.File]::Delete($tempPath)
    }

    Write-Host ""
    Write-Host "$([char]0x2713) mdx installed successfully to $installPath" -ForegroundColor Green
    Write-Host ""

    # Preserve both expandable entries like %JAVA_HOME%\bin and literal percent signs.
    $key = Get-Item -LiteralPath 'HKCU:\Environment'
    try {
        $userPath = $key.GetValue('Path', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        if ($null -eq $userPath) {
            $userPath = ''
            $pathType = 'ExpandString'
        } else {
            $pathType = $key.GetValueKind('Path')
        }
    } finally {
        $key.Dispose()
    }
    # Expand only for comparison, and only if Windows would expand this value.
    $searchPath = switch ($pathType) {
        'ExpandString' { [Environment]::ExpandEnvironmentVariables($userPath) }
        'String' { $userPath }
        default { throw "Unexpected user PATH registry type: $pathType" }
    }
    foreach ($entry in $searchPath -split ';') {
        if ($entry.Trim().Trim('"').TrimEnd('\') -ieq $installDir) {
            Write-Host "Run 'mdx --help' to get started" -ForegroundColor Cyan
            return
        }
    }

    Write-Host "Adding $installDir to PATH..." -ForegroundColor Yellow
    if ($userPath -and !$userPath.EndsWith(';')) {
        $userPath += ';'
    }
    Set-ItemProperty -LiteralPath 'HKCU:\Environment' -Name Path -Type $pathType -Value "$userPath$installDir"

    # Notify Explorer of the registry change so new terminals pick up the updated PATH.
    $notified = $false
    try {
        if (-not ('Mdx.EnvironmentChange' -as [type])) {
            Add-Type -Namespace Mdx -Name EnvironmentChange -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)]
public static extern IntPtr SendMessageTimeout(IntPtr hwnd, uint msg, IntPtr wParam,
    string lParam, uint flags, uint timeout, IntPtr result);
'@
        }
        # HWND_BROADCAST, WM_SETTINGCHANGE, SMTO_ABORTIFHUNG
        $result = [Mdx.EnvironmentChange]::SendMessageTimeout(0xffff, 0x1a, 0, 'Environment', 2, 1000, 0)
        $notified = $result -ne [IntPtr]::Zero
    } catch {
        Write-Verbose $_.Exception.Message
    }
    if (!$notified) {
        Write-Warning "Could not notify Windows of the PATH change. Sign out and back in if necessary."
    }

    Write-Host "$([char]0x2713) PATH updated. Restart your terminal for changes to take effect." -ForegroundColor Green
    Write-Host ""
    Write-Host "To use mdx immediately in this session, run:" -ForegroundColor Cyan
    Write-Host '  $env:Path += ";$env:LOCALAPPDATA\mdx"' -ForegroundColor White
}
