# CI test of netctl-setup.exe: install, sign in, update, uninstall. Changes the system it runs on.
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = "Stop"
$data = Join-Path $env:ProgramData "netctl"
$app = Join-Path $env:ProgramFiles "netctl"
$password = "Ci-Test-Pass 123"
$log = Join-Path $env:RUNNER_TEMP "setup.log"

function Install {
  $p = Start-Process $Setup -PassThru -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/PASSWORD=`"$password`"", "/LOG=`"$log`""
  if (-not $p.WaitForExit(180000)) { throw "setup did not finish within 3 minutes" }
  if ($p.ExitCode -ne 0) { throw "setup exit code $($p.ExitCode)" }
}
function Status($pw) {
  curl.exe -s -o NUL -w "%{http_code}" -H "Authorization: Bearer $pw" "$($script:url)api/summary"
}
function Expect($got, $want, $what) {
  if ("$got" -ne "$want") { throw "FAILED: ${what}: got '$got', expected '$want'" }
  Write-Host "ok: $what"
}

try {
  Install
  $svc = Get-CimInstance Win32_Service -Filter "Name='netctl'"
  Expect "$($svc.State) $($svc.StartMode) $($svc.StartName)" "Running Auto NT SERVICE\netctl" "service is running and automatic"
  $url = (Select-String -Path (Join-Path $app "netctl dashboard.url") -Pattern "^URL=(.+)$").Matches[0].Groups[1].Value
  Write-Host "Dashboard: $url"
  for ($i = 0; $i -lt 30 -and (Status $password) -ne "200"; $i++) { Start-Sleep 1 }
  Expect (Status $password) 200 "sign in with the password chosen in setup"
  Expect (Status "wrong") 401 "a wrong password is refused"
  foreach ($f in $data, "$data\data\master.key", "$data\data\access-token") {
    $who = (Get-Acl $f).Access | ForEach-Object { $_.IdentityReference.Value } | Sort-Object -Unique
    Expect ($who -join ", ") "BUILTIN\Administrators, NT AUTHORITY\SYSTEM, NT SERVICE\netctl" "only the service and administrators can open $f"
  }

  Install
  for ($i = 0; $i -lt 30 -and (Status $password) -ne "200"; $i++) { Start-Sleep 1 }
  Expect (Status $password) 200 "an update keeps the password and address"

  # The uninstaller relaunches itself from TEMP, so wait for its effects.
  Start-Process (Join-Path $app "unins000.exe") -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES" -Wait
  for ($i = 0; $i -lt 60 -and (Test-Path (Join-Path $app "netctl.exe")); $i++) { Start-Sleep 1 }
  Expect (Test-Path (Join-Path $app "netctl.exe")) "False" "program is gone after uninstall"
  Expect ([bool](Get-Service netctl -ErrorAction SilentlyContinue)) "False" "service is gone after uninstall"
  Expect (Test-Path "$data\data\master.key") "True" "data is kept after uninstall"
} finally {
  foreach ($f in $log, "$data\install.log", "$data\netctl.log") {
    if (Test-Path $f) { Write-Host "---- $f ----"; Get-Content $f -Tail 40 }
  }
}
