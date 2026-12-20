# Gerçek mikrofonla duman/ölçüm testi (kurulu kopyaya dokunmaz; metin yazılmaz: --dry-paste).
# Kullanım: smoke.ps1 -Exe <exe> -Name <örnek> -Game <kapali|acik|otomatik> -Wake <true|false> -Secs 60 [-Hook]
param([string]$Exe, [string]$Name = 'smoke', [string]$Game = 'kapali', [string]$Wake = 'true', [int]$Secs = 60, [switch]$Hook, [string[]]$ExtraArgs = @(), [int]$Warm = 8)
$cfgDir = Join-Path $env:APPDATA "Fisilti-$Name"; New-Item -ItemType Directory -Force $cfgDir | Out-Null
@"
language = "tr"
wake_word_enabled = $Wake
game_mode = "$Game"
auto_send = true
"@ | Set-Content -Encoding UTF8 (Join-Path $cfgDir 'config.toml')
$log = Join-Path $env:LOCALAPPDATA "Fisilti-$Name\fisilti.log"; if (Test-Path $log) { Remove-Item $log }
$env:FISILTI_INSTANCE = $Name
$a = @('--dry-paste'); if (-not $Hook) { $a += '--no-hook' }
$a += $ExtraArgs
$p = Start-Process $Exe -ArgumentList $a -PassThru
Start-Sleep $Warm
$q = Get-Process -Id $p.Id; $c0 = $q.TotalProcessorTime.TotalSeconds; $t0 = Get-Date
$ws = @(); $th = @()
for ($i = 0; $i -lt $Secs; $i += 5) { Start-Sleep 5; $q = Get-Process -Id $p.Id; $ws += [math]::Round($q.WorkingSet64/1MB,1); $th += $q.Threads.Count }
$q = Get-Process -Id $p.Id; $c1 = $q.TotalProcessorTime.TotalSeconds; $el = ((Get-Date) - $t0).TotalSeconds
$kids = (Get-CimInstance Win32_Process -Filter "ParentProcessId=$($p.Id)" | Measure-Object).Count
"CPU: {0:N2}% (tek çekirdek) ölçüm {1:N0} sn; çalışma kümesi MB: {2}; iş parçacığı: {3}; alt süreç: {4}" -f (100*($c1-$c0)/$el), $el, ($ws -join ','), ($th -join ','), $kids
Stop-Process $p -Force -ErrorAction SilentlyContinue
Get-Content $log | Where-Object { $_ -notmatch 'whisper_|ggml' } | Select-Object -Last 14
