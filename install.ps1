# Installs Lithium on Windows from a release's archive. Needs PowerShell 5.1 or later, and tar, which Windows has had
# since Windows 10.
#
#   irm https://raw.githubusercontent.com/john-ezra/lithium/main/install.ps1 | iex
#
# On a first install, run it as a script block with --service or --no-service to answer the login question without a
# terminal, as
#
#   & ([scriptblock]::Create((irm https://raw.githubusercontent.com/john-ezra/lithium/main/install.ps1))) --service
#
# Given `upgrade`, as lithium update gives it, it moves an install it made to the newest release.
#
#   LITHIUM_VERSION           the version to install, in place of the newest release
#   LITHIUM_HOME              Lithium's home, in place of ~\.lithium
#   LITHIUM_RELEASE_BASE_URL  where a release's files are downloaded from, in place of GitHub
#
# Each version unpacks into a folder of its own in the home's versions, where `current` is a junction to the one in
# use. The user's PATH holds current\bin, so an upgrade moves that one junction, and the path a service was installed
# by goes on leading to the newest.
param([string]$Mode = 'install')

$ErrorActionPreference = 'Stop'
# Windows PowerShell draws a progress bar for each download, which slows it many times over.
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 'Tls12'

# A throw, not an exit, so that a failure run through iex leaves the user's shell open.
function Fail([string]$Message) {
    throw "lithium install: $Message"
}

# A 404 is told apart so that a release still waiting for this system's archive says so.
function Fetch([string]$Url, [string]$File) {
    try {
        Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile $File
    } catch {
        $code = [int]$_.Exception.Response.StatusCode
        if ($code -eq 404) { Fail "release $version has no archive for $platform, or not yet: $Url is not there" }
        if ($code) { Fail "$Url answered HTTP $code" }
        Fail "cannot download ${Url}: $($_.Exception.Message)"
    }
}

function Main([string]$Mode) {
    if ($Mode -notin 'install', 'upgrade', '--service', '--no-service') {
        Fail "expected --service, --no-service or upgrade, got $Mode"
    }
    $repository = 'john-ezra/lithium'
    $base = if ($env:LITHIUM_RELEASE_BASE_URL) { $env:LITHIUM_RELEASE_BASE_URL } else { "https://github.com/$repository/releases/download" }
    $profileRoot = [IO.Path]::GetFullPath($env:USERPROFILE).TrimEnd('\')
    $root = if ($env:LITHIUM_HOME) { [IO.Path]::GetFullPath($env:LITHIUM_HOME).TrimEnd('\') } else { Join-Path $profileRoot '.lithium' }
    if ($root -ne $profileRoot -and -not $root.StartsWith("$profileRoot\", [StringComparison]::OrdinalIgnoreCase)) {
        Fail 'set LITHIUM_HOME to a folder inside your user profile'
    }
    $versions = Join-Path $root 'versions'
    $current = Join-Path $versions 'current'
    $bin = Join-Path $current 'bin'

    if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') { Fail "no release is built for Windows on $env:PROCESSOR_ARCHITECTURE" }
    $platform = 'windows-x64'
    # Windows' own, as Git's tar reads C: as the name of another machine.
    $tar = Join-Path $env:SystemRoot 'System32\tar.exe'
    if (-not (Test-Path $tar)) { Fail "tar is required, which Windows 10 and later include" }

    # Before anything is downloaded, so that a refusal leaves nothing behind.
    $link = Get-Item $current -Force -ErrorAction SilentlyContinue
    if ($Mode -eq 'upgrade' -and $link.LinkType -ne 'Junction') { Fail "$root holds no install this script made" }
    if ($link -and $link.LinkType -ne 'Junction') { Fail "$current is not a junction this script made: remove it and run this again" }

    $version = $env:LITHIUM_VERSION
    if (-not $version) {
        # A page of github.com, which is not held to the hourly limit of GitHub's API.
        try {
            $newest = Invoke-RestMethod -UseBasicParsing -Headers @{ Accept = 'application/json' } "https://github.com/$repository/releases/latest"
        } catch {
            Fail 'cannot ask GitHub for the newest release'
        }
        $version = $newest.tag_name -replace '^v', ''
    }
    # It names a folder beside `current`.
    if ($version -notmatch '^[0-9][0-9A-Za-z.-]*$') { Fail "cannot tell which version to install: set LITHIUM_VERSION, as 1.2.3" }

    $name = "lithium-$version-$platform"
    $folder = Join-Path $versions $version
    if (-not (Test-Path $folder)) {
        New-Item -ItemType Directory -Force $versions | Out-Null
        $staging = Join-Path $versions ".staging-$([IO.Path]::GetRandomFileName())"
        New-Item -ItemType Directory $staging | Out-Null
        try {
            Write-Host "Downloading Lithium $version"
            $archive = Join-Path $staging "$name.tar.gz"
            Fetch "$base/v$version/$name.tar.gz.sha256" (Join-Path $staging 'sha256')
            Fetch "$base/v$version/$name.tar.gz" $archive
            $expected = ((Get-Content (Join-Path $staging 'sha256') -Raw) -split '\s+')[0]
            if (-not $expected -or (Get-FileHash $archive -Algorithm SHA256).Hash -ne $expected) {
                Fail "$name.tar.gz is not the file its release's checksum is of"
            }
            & $tar -xzf $archive -C $staging
            if ($LASTEXITCODE -ne 0) { Fail "cannot unpack $name.tar.gz" }
            & (Join-Path $staging "$name\bin\lithium.exe") --help *> $null
            if ($LASTEXITCODE -ne 0) { Fail "the lithium in $name.tar.gz does not run here" }
            # Only now does the version's folder exist, so one that exists is whole.
            Move-Item (Join-Path $staging $name) $folder
        } finally {
            Remove-Item -Recurse -Force $staging -ErrorAction SilentlyContinue
        }
    }
    $fresh = -not $link
    # Takes away the junction alone, never the folder it leads to.
    if ($link) { [IO.Directory]::Delete($current) }
    New-Item -ItemType Junction -Path $current -Target $folder | Out-Null

    if ($Mode -eq 'upgrade') { return }
    # Read and written unexpanded, so that an entry such as %USERPROFILE%\bin stays as the user wrote it.
    $environment = Get-Item 'HKCU:\Environment'
    $path = $environment.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    $entries = @($path -split ';' | Where-Object { $_ })
    if ($entries -notcontains $bin) {
        Set-ItemProperty 'HKCU:\Environment' -Name Path -Value (($entries + $bin) -join ';') -Type ExpandString
        # Setting a variable through .NET tells Windows that the user's environment changed, which new terminals read.
        [Environment]::SetEnvironmentVariable('LITHIUM_INSTALLING', '1', 'User')
        [Environment]::SetEnvironmentVariable('LITHIUM_INSTALLING', $null, 'User')
        Write-Host "$bin is now on your PATH, for each terminal opened from now on."
    }
    # For the shell that ran this through iex.
    if (($env:Path -split ';') -notcontains $bin) { $env:Path = "$bin;$env:Path" }
    Write-Host "Lithium $version is installed."

    # A previous install can own the service. Reinstalling it would discard its settings and stop running work.
    $task = if ($env:LITHIUM_SERVICE) { $env:LITHIUM_SERVICE } else { 'lithiumd' }
    if (-not $fresh -or (Get-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue)) {
        Write-Host 'Startup at login is unchanged.'
    } elseif ($Mode -eq '--service') {
        & (Join-Path $bin 'lithiumd.exe') service install
        if ($LASTEXITCODE -ne 0) { Fail 'the commands are installed. Check the error above, then retry with lithium service install' }
        Write-Host 'Run lithium to open the interface.'
    } elseif ($Mode -eq '--no-service') {
        New-Item -ItemType Directory -Force (Join-Path $root 'userdata') | Out-Null
        Write-Host 'Run lithium serve, then run lithium in another terminal.'
        Write-Host 'To start automatically at login instead, run lithium service install.'
    } else {
        Write-Host 'Run lithium to choose how it starts and set up your providers.'
    }
    Write-Host 'The getting started guide is at https://lithium.space/docs'
}

Main $Mode
