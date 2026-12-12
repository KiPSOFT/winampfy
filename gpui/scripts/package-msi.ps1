#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$PackageDir,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$Output
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'The MSI packager requires a Windows host.' }
if ($Version -cnotmatch '^(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,4})$' -or
    ([version]$Version).Major -gt 255 -or ([version]$Version).Minor -gt 255 -or ([version]$Version).Build -gt 65535) {
    throw 'MSI version must have three numeric parts within 255.255.65535.'
}

$root = Get-Item -LiteralPath $PackageDir
if (-not $root.PSIsContainer -or ($root.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'PackageDir must be an ordinary directory.'
}
$Output = [IO.Path]::GetFullPath($Output)
if ([IO.Path]::GetExtension($Output) -ine '.msi' -or (Test-Path -LiteralPath $Output)) {
    throw 'Output must name a new .msi file.'
}
foreach ($relative in @('bin/winampfy.exe', 'bin/winampfy-milkdrop.exe', 'Resources/Starter.wsz', 'README.txt')) {
    if (-not (Test-Path -LiteralPath (Join-Path $root.FullName $relative) -PathType Leaf)) {
        throw "Portable payload is missing $relative."
    }
}
if (-not (Get-ChildItem -LiteralPath (Join-Path $root.FullName 'bin') -Filter '*projectM*.dll' -File)) {
    throw 'Portable payload is missing the shared projectM DLL.'
}

function Get-WixTool([string]$Name) {
    if ($env:WIX) {
        $candidate = Join-Path $env:WIX "bin/$Name.exe"
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    $cmd = Get-Command "$Name.exe" -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd) { return $cmd.Source }
    $programFiles = [Environment]::GetFolderPath([Environment+SpecialFolder]::ProgramFilesX86)
    $candidate = Join-Path $programFiles "WiX Toolset v3.14/bin/$Name.exe"
    if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    throw "WiX 3.14 tool '$Name.exe' is not installed; set WIX to its install directory."
}

function Get-WixId([string]$Prefix, [string]$RelativePath) {
    $bytes = [Text.Encoding]::UTF8.GetBytes($RelativePath.ToLowerInvariant())
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        return $Prefix + [BitConverter]::ToString($sha.ComputeHash($bytes)).Replace('-', '')
    } finally {
        $sha.Dispose()
    }
}

$components = [Collections.Generic.List[string]]::new()
$payload = [Collections.Generic.List[string]]::new()
function Convert-WixDirectory([IO.DirectoryInfo]$Folder, [string]$RelativeDir, [string]$DirectoryId) {
    foreach ($entry in Get-ChildItem -LiteralPath $Folder.FullName -Force | Sort-Object Name) {
        if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "Unexpected link in the MSI payload: $($entry.FullName)"
        }
        if ($entry.FullName -match '[$!]\(') { throw "WiX variable syntax is not allowed in $($entry.FullName)" }
        $relative = if ($RelativeDir) { "$RelativeDir/$($entry.Name)" } else { $entry.Name }
        $name = [Security.SecurityElement]::Escape($entry.Name)
        if ($entry.PSIsContainer) {
            $id = Get-WixId 'D_' $relative
            "<Directory Id=""$id"" Name=""$name"">"
            Convert-WixDirectory $entry $relative $id
            '</Directory>'
        } else {
            $component = Get-WixId 'C_' $relative
            $file = Get-WixId 'F_' $relative
            $components.Add("<ComponentRef Id=""$component"" />")
            $payload.Add($relative)
            $source = [Security.SecurityElement]::Escape($entry.FullName)
            "<Component Id=""$component"" Guid=""*"" Win64=""yes"">"
            "<File Id=""$file"" Name=""$name"" Source=""$source"" KeyPath=""yes"">"
            if ($relative -ieq 'bin/winampfy.exe') {
                "<Shortcut Id=""WinampfyStartMenuShortcut"" Directory=""ProgramMenuFolder"" Name=""Winampfy"" Description=""Winampfy"" Advertise=""yes"" WorkingDirectory=""$DirectoryId"" />"
            }
            '</File></Component>'
        }
    }
}

$candle = Get-WixTool 'candle'
$light = Get-WixTool 'light'
$files = (Convert-WixDirectory $root '' 'INSTALLFOLDER') -join [Environment]::NewLine
$refs = $components -join [Environment]::NewLine
$wxs = @"
<?xml version="1.0" encoding="utf-8"?>
<Wix xmlns="http://schemas.microsoft.com/wix/2006/wi">
  <Product Id="*" Name="Winampfy" Manufacturer="KiPSOFT" Language="1033" Version="$Version"
           UpgradeCode="{6FD9656A-A3DC-46C8-AF81-120CE3D8D1E3}">
    <Package InstallerVersion="500" Compressed="yes" InstallScope="perMachine" />
    <MajorUpgrade DowngradeErrorMessage="A newer version of Winampfy is already installed." />
    <MediaTemplate EmbedCab="yes" />
    <Directory Id="TARGETDIR" Name="SourceDir">
      <Directory Id="ProgramFiles64Folder">
        <Directory Id="INSTALLFOLDER" Name="Winampfy">
$files
        </Directory>
      </Directory>
      <Directory Id="ProgramMenuFolder" />
    </Directory>
    <Feature Id="Winampfy" Title="Winampfy" Level="1">
$refs
    </Feature>
  </Product>
</Wix>
"@

$temp = Join-Path ([IO.Path]::GetTempPath()) "winampfy-msi-$([Guid]::NewGuid().ToString('N'))"
[void][IO.Directory]::CreateDirectory($temp)
try {
    $manifest = Join-Path $temp 'Winampfy.wxs'
    $wixobj = Join-Path $temp 'Winampfy.wixobj'
    $candidate = Join-Path $temp 'Winampfy.msi'
    [IO.File]::WriteAllText($manifest, $wxs, [Text.UTF8Encoding]::new($false))
    & $candle -nologo -arch x64 -out $wixobj $manifest
    if ($LASTEXITCODE -ne 0) { throw "WiX compiler failed ($LASTEXITCODE)." }
    & $light -nologo -out $candidate $wixobj
    if ($LASTEXITCODE -ne 0) { throw "WiX linker/validation failed ($LASTEXITCODE)." }
    if ($env:GITHUB_ACTIONS -eq 'true') {
        # Administrative extraction only writes an image to the scratch folder.
        $scratch = Join-Path $temp 'extracted'
        $log = Join-Path $temp 'msiexec.log'
        $installerArgs = '/a "{0}" /qn TARGETDIR="{1}" /l*v "{2}"' -f $candidate, $scratch, $log
        $installer = Start-Process -FilePath (Join-Path $env:WINDIR 'System32/msiexec.exe') -ArgumentList $installerArgs -Wait -PassThru
        if ($installer.ExitCode -ne 0) {
            if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log -Tail 45 | Write-Host }
            throw "MSI administrative extraction failed ($($installer.ExitCode))."
        }
        $players = @(Get-ChildItem -LiteralPath $scratch -Filter 'winampfy.exe' -Recurse -File)
        if ($players.Count -ne 1 -or $players[0].Directory.Name -ne 'bin') {
            throw 'MSI administrative image did not preserve the bin directory.'
        }
        $extracted = $players[0].Directory.Parent.FullName
        foreach ($relative in $payload) {
            $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $extracted $relative)).Hash
            $expected = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $root.FullName $relative)).Hash
            if ($actual -ne $expected) { throw "MSI verification failed for $relative." }
        }
        foreach ($probe in @(
                @{ Path = 'bin/winampfy.exe'; Argument = '--skin-check' },
                @{ Path = 'bin/winampfy-milkdrop.exe'; Argument = '--self-test-follow' }
            )) {
            $result = Start-Process -FilePath (Join-Path $extracted $probe.Path) -WorkingDirectory $extracted -ArgumentList $probe.Argument -Wait -PassThru
            if ($result.ExitCode -ne 0) { throw "MSI smoke check $($probe.Argument) failed ($($result.ExitCode))." }
        }
        Write-Host "Verified all $($payload.Count) files and both executables from the MSI image."
    }
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($Output))
    [IO.File]::Move($candidate, $Output)
    Write-Host "Created $Output"
} finally {
    Remove-Item -LiteralPath $temp -Recurse -Force
}
