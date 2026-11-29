param([string]$Which, [int]$Port, [int]$SizeMB = 400)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$sd = Join-Path $env:TEMP "shard-bench-$Which"
Remove-Item -Recurse -Force $sd -ErrorAction SilentlyContinue
$uid = "123456789012345678"
New-Item -ItemType Directory -Force "$sd\users\$uid" | Out-Null
'{"id": "123456789012345678", "username": "b", "display_name": "B", "avatar": null}' | Set-Content -Encoding ascii "$sd\users\$uid\profile.json"
'{"user_id": "123456789012345678"}' | Set-Content -Encoding ascii "$sd\session.json"
$env:SHARD_DATA_DIR = $sd; $env:SHARD_PORT = "$Port"; $env:SHARD_QUIET = "1"
if ($Which -eq "rust") { $exe = "$root\rust\target\release\SharD.exe"; $args = @("--headless") }
else { $exe = "$root\backend\.venv\Scripts\python.exe"; $args = @("$root\backend\shard_desktop.py", "--headless") }
$sw = [Diagnostics.Stopwatch]::StartNew()
$p = Start-Process -FilePath $exe -ArgumentList $args -RedirectStandardOutput "$sd.out" -RedirectStandardError "$sd.err" -PassThru -WindowStyle Hidden -WorkingDirectory "$root\backend"
$tok = $null
while (-not $tok -and $sw.Elapsed.TotalSeconds -lt 60) { Start-Sleep -Milliseconds 20; if (Test-Path "$sd.out") { $raw = "$(Get-Content "$sd.out" -Raw)"; $m = [regex]::Match($raw,'t=([^\s]+)'); if ($m.Success) { $tok = $m.Groups[1].Value } } }
$H = @{"X-SharD-Token" = $tok}
while ($true) { try { Invoke-WebRequest -UseBasicParsing -Headers $H "http://127.0.0.1:$Port/api/files" | Out-Null; break } catch { Start-Sleep -Milliseconds 20 } }
$startup = $sw.Elapsed.TotalMilliseconds
Start-Sleep -Seconds 3
$pid2 = $p.Id
$child = Get-CimInstance Win32_Process -Filter "Name='python.exe'" | Where-Object { $_.CommandLine -like "*shard_desktop.py*--headless*" -and $_.ExecutablePath -notlike "*\.venv\*" } | Select-Object -First 1
if ($child) { $pid2 = $child.ProcessId }  # the venv launcher starts the real python as a child
$proc = Get-Process -Id $pid2; $idle = $proc.WorkingSet64 / 1MB; $idlePriv = $proc.PrivateMemorySize64 / 1MB
$file = "$sd-data.bin"
$buf = New-Object byte[] (1MB); (New-Object Random 5).NextBytes($buf)
$fs = [IO.File]::Create($file); for ($i = 0; $i -lt $SizeMB; $i++) { $fs.Write($buf, 0, $buf.Length) }; $fs.Close()
$cpu0 = $proc.TotalProcessorTime.TotalSeconds
$sw.Restart()
$up = Invoke-RestMethod -Method Post -Headers $H -InFile $file -ContentType "application/octet-stream" "http://127.0.0.1:$Port/api/files?name=big.bin"
$upS = $sw.Elapsed.TotalSeconds
$sw.Restart()
Invoke-WebRequest -UseBasicParsing -Headers $H "http://127.0.0.1:$Port/api/files/$($up.id)/content" -OutFile "$sd-back.bin"
$downS = $sw.Elapsed.TotalSeconds
$proc.Refresh(); $cpu = $proc.TotalProcessorTime.TotalSeconds - $cpu0; $peak = $proc.PeakWorkingSet64 / 1MB
# list latency with 300 files
1..300 | ForEach-Object { Invoke-RestMethod -Method Post -Headers $H -Body "x$_" -ContentType "application/octet-stream" "http://127.0.0.1:$Port/api/files?name=f$_.txt" | Out-Null }
$sw.Restart(); 1..20 | ForEach-Object { Invoke-WebRequest -UseBasicParsing -Headers $H "http://127.0.0.1:$Port/api/files" | Out-Null }; $listMs = $sw.Elapsed.TotalMilliseconds / 20
$same = (Get-FileHash $file).Hash -eq (Get-FileHash "$sd-back.bin").Hash
Stop-Process -Id $pid2 -Force; Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
Remove-Item -Force $file, "$sd-back.bin" -ErrorAction SilentlyContinue
"{0}: startup {1:N0} ms | idle RAM {2:N1} MB (private {3:N1}) | upload {4:N0} MB/s | download {5:N0} MB/s | CPU {6:N1} s | peak RAM {7:N0} MB | list 300 files {8:N1} ms | identical {9}" -f $Which, $startup, $idle, $idlePriv, ($SizeMB / $upS), ($SizeMB / $downS), $cpu, $peak, $listMs, $same
