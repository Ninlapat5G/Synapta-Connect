#Requires -RunAsAdministrator
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Previous,
    [Parameter(Mandatory)][string]$Candidate
)

$ErrorActionPreference = 'Stop'
$data = Join-Path $env:ProgramData 'SynaptaConnect'
$installed = Join-Path $env:ProgramFiles 'SynaptaConnect/synapta-connect.exe'
$port = 52402
$base = "http://127.0.0.1:$port/api/v1/local"
$owner = [Security.Principal.WindowsIdentity]::GetCurrent().Name
if ((Get-Service SynaptaConnect,SynaptaConnectUpdater -ErrorAction SilentlyContinue) -or (Test-Path $data) -or (Test-Path $installed)) {
    throw 'This test requires a clean Windows runner.'
}

function Invoke-Agent([string]$Agent, [string[]]$Arguments) {
    & $Agent @Arguments --json
    if ($LASTEXITCODE -ne 0) { throw "$($Arguments[0]) exited with code $LASTEXITCODE" }
}

function Wait-Status([string]$Version) {
    for ($i = 0; $i -lt 45; $i++) {
        try {
            $health = Invoke-RestMethod "$base/health" -TimeoutSec 2
            if ($health.version -eq $Version) {
                $token = (Get-Content -LiteralPath (Join-Path $data 'local_token') -Raw).Trim()
                return Invoke-RestMethod "$base/status" -TimeoutSec 2 -Headers @{ 'X-Synapta-Local' = $token }
            }
        } catch {
            if ($i -eq 44) { throw }
        }
        Start-Sleep -Seconds 1
    }
    throw "Windows Service did not report version $Version"
}

$candidateVersion = [IO.Path]::GetFileNameWithoutExtension($Candidate) -replace '^SynaptaConnect-v',''
try {
    Invoke-Agent $Previous @('install', '--port', '52401', '--discovery-port', '52400', '--local-port', "$port", '--owner', $owner)
    $before = Wait-Status '0.3.19'
    if (!$before.host_pubkey_fingerprint) { throw 'Missing original host fingerprint' }
    Invoke-Agent $Candidate @('upgrade')
    $after = Wait-Status $candidateVersion
    if ($after.host_pubkey_fingerprint -ne $before.host_pubkey_fingerprint -or $after.agent.mode -ne 'service') {
        throw 'Upgrade did not preserve the host identity or service mode'
    }
    $panel = Invoke-WebRequest "http://127.0.0.1:$port/synaptaconnect" -UseBasicParsing -TimeoutSec 5
    if ($panel.StatusCode -ne 200) { throw 'Installed Web Panel did not load' }
    Write-Output 'Windows service installation, upgrade, identity preservation and Web Panel passed.'
} finally {
    if (Test-Path -LiteralPath $installed) { Invoke-Agent $Candidate @('uninstall', '--keep-data') }
}
if (Get-Service SynaptaConnect,SynaptaConnectUpdater -ErrorAction SilentlyContinue) {
    throw 'Uninstall left a Windows Service registered'
}
