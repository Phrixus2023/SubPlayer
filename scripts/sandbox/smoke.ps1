# SubPlayer 干净机冒烟测试（在 Windows 沙盒里跑）
#
# 判据四行：装上了没 / 30 秒后进程还活着没 / 日志里有没有缺依赖的报错 / 卸载后有没有残留。
# 结果写到 C:\out\result.txt（映射到主机 .tmp\sandbox-out），截图 C:\out\shot.png。

$ErrorActionPreference = 'Continue'
$out = 'C:\out'
$dest = 'C:\sp'
$log = Join-Path $out 'result.txt'
New-Item -ItemType Directory -Force -Path $out | Out-Null
"=== SubPlayer 冒烟 $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss') ===" | Out-File $log -Encoding utf8

function Say($t) { $t | Out-File $log -Append -Encoding utf8 }

# 1. 静默安装到临时目录
# 目录里可能留着好几个旧版本，取最新那个（按修改时间），别拿 0.1.0 去测
$setup = Get-ChildItem 'C:\installer\*.exe' -ErrorAction SilentlyContinue |
  Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $setup) { Say 'FAIL: C:\installer 里没有安装包'; exit 1 }
Say "安装包: $($setup.Name) $([math]::Round($setup.Length/1MB,1)) MB"
$sw = [Diagnostics.Stopwatch]::StartNew()
Start-Process $setup.FullName -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/DIR=$dest" -Wait
Say "安装耗时: $([int]$sw.Elapsed.TotalSeconds) 秒"
$exe = Join-Path $dest 'subplayer.exe'
Say "装上了没: $(Test-Path $exe)"

# 2. 起程序（有样本就带样本，走完整启动路径）
$sample = Get-ChildItem 'C:\samples\*.mkv', 'C:\samples\*.mp4' -ErrorAction SilentlyContinue | Select-Object -First 1
$startArgs = if ($sample) { @($sample.FullName) } else { @() }
Say "样本: $(if ($sample) { $sample.Name } else { '无（只验启动）' })"
$p = Start-Process $exe -ArgumentList $startArgs -PassThru
Start-Sleep -Seconds 30
$alive = -not $p.HasExited
Say "30 秒后进程存活: $alive$(if (-not $alive) { " 退出码 $($p.ExitCode)" } else { '' })"

# 3. 翻日志：干净机上最常见的失败是缺 ffmpeg / 缺 Python 运行时
$err = Join-Path $env:APPDATA 'SubPlayer\player-error.log'
if (Test-Path $err) {
  $tail = Get-Content $err -Tail 30
  Say '--- player-error.log 尾部 ---'
  $tail | ForEach-Object { Say $_ }
  $bad = $tail | Select-String -Pattern 'WinError 2|未找到|not found|Traceback' -SimpleMatch:$false
  Say "可疑报错条数: $($bad.Count)"
} else {
  Say '（没有 player-error.log，通常说明启动没走到报错分支）'
}

# 4. 截图留证
try {
  Add-Type -AssemblyName System.Drawing
  $bmp = New-Object System.Drawing.Bitmap 1280, 800
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen(0, 0, 0, 0, $bmp.Size)
  $bmp.Save((Join-Path $out 'shot.png'), [System.Drawing.Imaging.ImageFormat]::Png)
  $g.Dispose(); $bmp.Dispose()
  Say '截图: shot.png'
} catch { Say "截图失败: $($_.Exception.Message)" }

# 5. 卸载，看残留
Get-Process subplayer -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Seconds 2
$unins = Join-Path $dest 'unins000.exe'
if (Test-Path $unins) {
  Start-Process $unins -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait
  Start-Sleep -Seconds 2
}
Say "卸载后程序目录还在: $(Test-Path $dest)"
Say "用户目录还在: $(Test-Path (Join-Path $env:APPDATA 'SubPlayer')) / $(Test-Path (Join-Path $env:LOCALAPPDATA 'Programs\SubPlayer'))"
Say '=== 完 ==='
