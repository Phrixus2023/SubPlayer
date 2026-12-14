# 沙盒内诊断：SubPlayer 起不来的真实原因
# 用法（沙盒里）：powershell -ExecutionPolicy Bypass -NoProfile -File C:\sandbox\diag.ps1
# 结果写到 C:\out\diag.txt（宿主机对应 .tmp\sandbox-out\diag.txt）

$ErrorActionPreference = 'Continue'
$out = 'C:\out\diag.txt'
if (Test-Path $out) { Remove-Item $out -Force -ErrorAction SilentlyContinue }
function W([string]$s) { $s | Out-File -FilePath $out -Append -Encoding utf8 }

W "=== SubPlayer 沙盒诊断 $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss') ==="
W ""

W "--- 系统 ---"
$os = Get-CimInstance Win32_OperatingSystem
W ("  " + $os.Caption + "  build " + [Environment]::OSVersion.Version.ToString())
W ("  内存 " + [math]::Round($os.TotalVisibleMemorySize / 1MB, 1) + " GB")
W ""

W "--- 显示适配器（决定 OpenGL 能不能起来）---"
Get-CimInstance Win32_VideoController | ForEach-Object {
    W ("  " + $_.Name + " | 驱动 " + $_.DriverVersion + " | " + $_.VideoProcessor)
}
W ""

W "--- 安装位置 ---"
$cand = @(
    "$env:LOCALAPPDATA\Programs\SubPlayer\subplayer.exe",
    "C:\sp\subplayer.exe",
    "C:\Program Files\SubPlayer\subplayer.exe"
)
$exe = $cand | Where-Object { Test-Path $_ } | Select-Object -First 1

if (-not $exe) {
    W "  ! 常见位置没找到 subplayer.exe，列一下候选目录里的子目录："
    foreach ($d in @("$env:LOCALAPPDATA\Programs", "C:\sp", "C:\Program Files", "C:\Program Files (x86)")) {
        if (Test-Path $d) {
            Get-ChildItem $d -Directory -ErrorAction SilentlyContinue | ForEach-Object { W ("    " + $_.FullName) }
        }
    }
} else {
    $root = Split-Path $exe
    W ("  " + $exe)
    W ""
    W "--- 同目录关键文件 ---"
    foreach ($n in @('vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll', 'concrt140.dll',
                     'vendor\mpv\libmpv-2.dll', 'vendor\python\python.exe',
                     'vendor\ffmpeg\bin\ffmpeg.exe', 'app\main.py')) {
        if (Test-Path (Join-Path $root $n)) { W ("  ok    " + $n) } else { W ("  MISS  " + $n) }
    }
    W ""

    W "--- 直接启动，抓 stderr（最多等 20 秒）---"
    $so = Join-Path $env:TEMP 'sp-stdout.txt'
    $se = Join-Path $env:TEMP 'sp-stderr.txt'
    Remove-Item $so, $se -Force -ErrorAction SilentlyContinue
    try {
        $p = Start-Process -FilePath $exe -WorkingDirectory $root -PassThru `
             -RedirectStandardOutput $so -RedirectStandardError $se
        $alive = $false
        for ($i = 0; $i -lt 20; $i++) {
            Start-Sleep -Seconds 1
            if ($p.HasExited) { break }
        }
        if (-not $p.HasExited) {
            $alive = $true
            W "  进程存活 20 秒（说明进程没崩，是窗口/渲染层面的问题）"
            # 窗口列表
            W "--- 顶层窗口 ---"
            Get-Process | Where-Object { $_.MainWindowTitle } | ForEach-Object {
                W ("  " + $_.ProcessName + " -> " + $_.MainWindowTitle)
            }
            Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        } else {
            W ("  进程已退出，退出码 " + $p.ExitCode)
        }
    } catch {
        W ("  启动失败：" + $_.Exception.Message)
    }
    Start-Sleep -Milliseconds 500
    if (Test-Path $se) {
        $t = (Get-Content $se -Raw -ErrorAction SilentlyContinue)
        W "--- stderr ---"
        if ($t) { W $t.Trim() } else { W "  （空）" }
    }
    if (Test-Path $so) {
        $t = (Get-Content $so -Raw -ErrorAction SilentlyContinue)
        W "--- stdout ---"
        if ($t) { W $t.Trim() } else { W "  （空）" }
    }
    W ""

    W "--- 应用自己的日志 ---"
    $logs = @("$env:APPDATA\SubPlayer", (Join-Path $root 'work'), (Join-Path $root 'logs'))
    foreach ($d in $logs) {
        if (Test-Path $d) {
            Get-ChildItem $d -Filter *.log -Recurse -ErrorAction SilentlyContinue |
                Sort-Object LastWriteTime -Descending | Select-Object -First 3 | ForEach-Object {
                    W ("  == " + $_.FullName + "  (" + $_.LastWriteTime.ToString('HH:mm:ss') + ")")
                    Get-Content $_.FullName -Tail 30 -ErrorAction SilentlyContinue | ForEach-Object { W ("    " + $_) }
                }
        }
    }
    W ""
}

W "--- 近 2 小时的应用错误事件 ---"
try {
    Get-WinEvent -FilterHashtable @{ LogName = 'Application'; StartTime = (Get-Date).AddHours(-2) } -ErrorAction SilentlyContinue |
        Where-Object { $_.Message -match 'subplayer|Application Error|KERNELBASE|ucrtbase|libmpv' } |
        Select-Object -First 8 | ForEach-Object {
            $m = ($_.Message -replace "`r?`n", ' ')
            if ($m.Length -gt 260) { $m = $m.Substring(0, 260) }
            W ("  " + $_.TimeCreated.ToString('HH:mm:ss') + " [" + $_.ProviderName + "] " + $m)
        }
} catch {
    W ("  读事件日志失败：" + $_.Exception.Message)
}

W ""
W "=== 完 ==="
Write-Host ""
Write-Host "诊断结果已写入 C:\out\diag.txt"
