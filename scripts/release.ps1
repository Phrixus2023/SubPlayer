# SubPlayer 一键出包 + 干净机验证
#
#   powershell -File scripts\release.ps1 -Version 0.9.8
#   powershell -File scripts\release.ps1 -Version 0.9.8 -NoVerify      # 只出包
#   powershell -File scripts\release.ps1 -Version 0.9.8 -OnlyVerify    # 只验证已有安装包
#
# 系统自带的 Windows PowerShell 5.1 和 PowerShell 7 都能跑（见 Start-Isolated）。
# 脚本里带中文，文件须保持 UTF-8 with BOM，否则 5.1 会按 GBK 读错中文比较串。
#
# 验证不会碰本机已装的 SubPlayer：
#   1. 备份卸载记录与开始菜单快捷方式；
#   2. 静默装到 .tmp\relcheck-<ver>\app（/DIR 指定，不动默认目录）；
#   3. 用空白的 APPDATA / LOCALAPPDATA / USERPROFILE 启动，等价新机器；
#   4. 查后端（模型清单未下载、音乐缺权重、电视/广播预置、端口自治、用户数据隔离）；
#   5. 播放器还在跑的时候再覆盖安装一遍——旧进程锁文件导致升级失败，是真实踩过的坑；
#   6. 静默卸载，回填卸载记录与快捷方式，用 sha256 + 文件数确认本机那份没被改动。
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Version,
    [switch]$NoVerify,
    [switch]$OnlyVerify
)

$ErrorActionPreference = 'Stop'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch { }
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$dist = Join-Path $root 'dist\SubPlayer'
$setup = Join-Path $root "dist\installer\SubPlayer-$Version-Setup.exe"
$cargoToml = Join-Path $root 'rust\player\Cargo.toml'
$iss = Join-Path $root 'installer\subplayer.iss'
$iscc = Join-Path $root '.tools\inno6\ISCC.exe'
$uninstKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{EDFC88F5-732B-4D24-B95F-DD43366F6ECB}_is1'
$startMenu = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\SubPlayer.lnk'
$forbidden = @('.gguf', '.mkv', '.mp4', '.mp3', '.wav', '.flac', '.tsv', '.srt', '.ass')
$mustHave = @(
    'subplayer.exe', 'yaoapp.exe', 'app\main.py', 'vendor\python\pythonw.exe',
    'vendor\python\python313.dll', 'vcruntime140.dll', 'vcruntime140_1.dll',
    'vendor\llama\llama-server.exe', 'vendor\llama\vulkan-1.dll',
    'vendor\funasr\llama-funasr-cli.exe', 'vendor\funasr\vcruntime140.dll',
    'vendor\ffmpeg\bin\ffmpeg.exe', 'vendor\ffmpeg\bin\ffprobe.exe',
    'vendor\mpv\libmpv-2.dll', 'vendor\mpv\vulkan-1.dll',
    'models\ocr\det.onnx', 'models\ocr\rec.onnx',
    'tools\audiocpp\dist\audiocpp_server.exe', 'tools\audiocpp\dist\backend.txt',
    'tools\audiocpp\dist\vulkan-1.dll', 'tools\audiocpp\dist\ggml-vulkan.dll',
    'tools\audiocpp\dist\ggml.dll', 'tools\audiocpp\dist\model_specs\ace_music.json',
    'tools\audiocpp\dist\model_specs\htdemucs_6stems.json',
    'tools\audiocpp\dist\model_specs\bs_roformer.json',
    'tools\crispasr\vulkan\crispasr-windows-x86_64-vulkan\crispasr.exe',
    'tools\crispasr\vulkan\crispasr-windows-x86_64-vulkan\crispasr.dll',
    'tools\crispasr\vulkan\crispasr-windows-x86_64-vulkan\ggml-vulkan.dll',
    'tools\crispasr\vulkan\crispasr-windows-x86_64-vulkan\vulkan-1.dll',
    'tools\crispasr\vulkan\crispasr-windows-x86_64-vulkan\vcruntime140.dll',
    'docs\help-zh.html', 'docs\help-en.html'
)

function Say([string]$msg) { Write-Host $msg }

# 卸载记录的备份 / 回填。不走 reg.exe：有的机器上它被策略拦掉，
# 这里直接用 .NET 注册表 API，值名、类型、数据原样存取。
function Backup-RegKey([string]$subKey, [string]$path) {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($subKey)
    if (-not $key) { return $false }
    $vals = @()
    foreach ($n in $key.GetValueNames()) {
        $kind = $key.GetValueKind($n).ToString()
        $val = $key.GetValue($n, $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $vals += [pscustomobject]@{ Name = $n; Kind = $kind; Value = $val }
    }
    $key.Close()
    [pscustomobject]@{ Key = $subKey; Values = $vals } | Export-Clixml -LiteralPath $path -Depth 4
    return $true
}

function Restore-RegKey([string]$subKey, [string]$path) {
    $bk = Import-Clixml -LiteralPath $path
    [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree($subKey, $false)
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($subKey)
    foreach ($v in $bk.Values) {
        $kind = [Microsoft.Win32.RegistryValueKind]$v.Kind
        $val = $v.Value
        if ($kind -eq [Microsoft.Win32.RegistryValueKind]::Binary) { $val = [byte[]]$val }
        $key.SetValue($v.Name, $val, $kind)
    }
    $key.Close()
}

# 带一组隔离环境变量起进程。
# PowerShell 7 有 Start-Process -Environment；系统自带的 5.1 没有，
# 退回到「临时改当前进程的环境变量 → 启动 → 立刻还原」：子进程继承的是
# 创建那一刻的环境，启动完就还原不影响父进程后面的事。
function Start-Isolated([string]$exe, [string]$workdir, [hashtable]$envMap) {
    if ($PSVersionTable.PSVersion.Major -ge 7) {
        return Start-Process $exe -WorkingDirectory $workdir -PassThru -Environment $envMap
    }
    $saved = @{}
    foreach ($k in $envMap.Keys) {
        $saved[$k] = [Environment]::GetEnvironmentVariable($k, 'Process')
        [Environment]::SetEnvironmentVariable($k, [string]$envMap[$k], 'Process')
    }
    try {
        return Start-Process $exe -WorkingDirectory $workdir -PassThru
    } finally {
        foreach ($k in $envMap.Keys) {
            [Environment]::SetEnvironmentVariable($k, $saved[$k], 'Process')
        }
    }
}

# ------------------------------------------------------------------ 出包三段

function Set-Version([string]$v) {
    $text = Get-Content -LiteralPath $cargoToml -Raw -Encoding UTF8
    if ($text -notmatch '(?m)^version = "[^"]+"') { throw 'Cargo.toml 里没找到 version 行' }
    $new = [regex]::Replace($text, '(?m)^version = "[^"]+"', "version = `"$v`"", 1)
    # 已经是目标版本就别重写（Set-Content 会动 BOM / 换行，也没必要）
    if ($new -ne $text) { Set-Content -LiteralPath $cargoToml -Value $new -Encoding UTF8 -NoNewline }

    $text = Get-Content -LiteralPath $iss -Raw -Encoding UTF8
    if ($text -notmatch '(?m)^#define AppVer "[^"]+"') { throw 'subplayer.iss 里没找到 AppVer 行' }
    $new = [regex]::Replace($text, '(?m)^#define AppVer "[^"]+"', "#define AppVer `"$v`"", 1)
    if ($new -ne $text) { Set-Content -LiteralPath $iss -Value $new -Encoding UTF8 -NoNewline }
    Say "[1/4] 版本号 → $v"
}

function Invoke-Build {
    Say '[2/4] 编译播放器…'
    Push-Location (Join-Path $root 'rust\player')
    try {
        & cargo build --release --bin subplayer
        if ($LASTEXITCODE -ne 0) { throw 'cargo build 失败' }
    } finally { Pop-Location }
    Say '      编译完成'
}

function Invoke-Pack([string]$v) {
    Say '[3/4] 铺 dist …'
    & (Join-Path $root '.venv\Scripts\python.exe') 'scripts\pack.py' '--mirror'
    if ($LASTEXITCODE -ne 0) { throw 'pack.py 失败' }

    $bad = Get-ChildItem $dist -Recurse -File | Where-Object { $forbidden -contains $_.Extension.ToLower() }
    if ($bad) { throw ('dist 里混进了不该发行的文件：' + (($bad | Select-Object -First 10).FullName -join '; ')) }
    $missing = $mustHave | Where-Object { -not (Test-Path (Join-Path $dist $_)) }
    if ($missing) { throw ('dist 缺件：' + ($missing -join '; ')) }

    Say '      → 发布目录自检（清单 / 版本 / PE 依赖 / 自带 Python / 侧车启动 / libmpv）…'
    & (Join-Path $root '.venv\Scripts\python.exe') 'scripts\check_dist.py' '--dir' $dist '--version' $v '--fresh' | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'check_dist 自检失败（看上方 FAIL 项）' }

    $files = Get-ChildItem $dist -Recurse -File
    Say ("      dist {0} 个文件 / {1:N0} MB" -f $files.Count, (($files | Measure-Object Length -Sum).Sum / 1MB))
}

function Invoke-Installer([string]$v) {
    Say '[4/4] 编安装包（约 5 分钟）…'
    New-Item -ItemType Directory -Force (Join-Path $root 'logs') | Out-Null
    & $iscc 'installer\subplayer.iss' *> (Join-Path $root 'logs\iscc.out')
    if ($LASTEXITCODE -ne 0) { throw 'ISCC 失败，看 logs\iscc.out' }
    $exe = Join-Path $root "dist\installer\SubPlayer-$v-Setup.exe"
    if (-not (Test-Path $exe)) { throw "没生成 $exe" }
    Say ("      {0}  {1:N0} B" -f (Split-Path $exe -Leaf), (Get-Item $exe).Length)
    return $exe
}

# ------------------------------------------------------------------ 干净机验证

function Test-Release([string]$v) {
    $checks = New-Object System.Collections.ArrayList
    function Check([string]$name, [bool]$ok, [string]$detail = '') {
        [void]$checks.Add([pscustomobject]@{ Name = $name; Ok = $ok })
        $tag = if ($ok) { 'PASS' } else { 'FAIL' }
        Say ("      {0}  {1}{2}" -f $tag, $name, $(if ($detail) { "  [$detail]" } else { '' }))
    }

    Say '验证：干净机安装（不动本机已装版本）'
    $work = Join-Path $root ".tmp\relcheck-$v"
    if (Test-Path $work) { Remove-Item $work -Recurse -Force }
    $app = Join-Path $work 'app'
    $appdata = Join-Path $work 'appdata'
    $localapp = Join-Path $work 'local'
    $homeDir = Join-Path $work 'home'
    foreach ($d in $app, $appdata, $localapp, $homeDir) { New-Item -ItemType Directory -Force $d | Out-Null }

    $oldProps = Get-ItemProperty $uninstKey -ErrorAction SilentlyContinue
    $oldVer = if ($oldProps) { $oldProps.DisplayVersion } else { '' }
    $oldLoc = if ($oldProps -and $oldProps.InstallLocation) { $oldProps.InstallLocation.TrimEnd('\') } else { '' }
    $oldDir = $oldLoc
    $oldHash = if ($oldDir -and (Test-Path (Join-Path $oldDir 'subplayer.exe'))) {
        (Get-FileHash (Join-Path $oldDir 'subplayer.exe') -Algorithm SHA256).Hash
    } else { '' }
    $oldCount = if ($oldDir -and (Test-Path $oldDir)) {
        (Get-ChildItem $oldDir -Recurse -File -ErrorAction SilentlyContinue).Count
    } else { 0 }

    $backupReg = Join-Path $work 'uninstall-backup.xml'
    $backupLnk = Join-Path $work 'startmenu.lnk'
    $uninstSub = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{EDFC88F5-732B-4D24-B95F-DD43366F6ECB}_is1'
    $hadReg = Backup-RegKey $uninstSub $backupReg
    if (Test-Path $startMenu) { Copy-Item $startMenu $backupLnk -Force }

    $env1 = @{
        APPDATA = $appdata; LOCALAPPDATA = $localapp; USERPROFILE = $homeDir
        HOMEDRIVE = 'D:'; HOMEPATH = $homeDir.Substring(2)
        TEMP = (Join-Path $homeDir 'Temp'); TMP = (Join-Path $homeDir 'Temp')
    }
    $player = $null

    try {
        Say '      → 静默安装 …'
        $p = Start-Process $setup -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART',
            '/NOCLOSEAPPLICATIONS', "/DIR=$app", "/LOG=$work\install.log" -PassThru -Wait
        Check '静默安装返回 0' ($p.ExitCode -eq 0) "$($p.ExitCode)"
        Check '安装到指定目录' (Test-Path (Join-Path $app 'subplayer.exe'))
        $props = Get-ItemProperty $uninstKey -ErrorAction SilentlyContinue
        Check '卸载记录版本号正确' ($props -and $props.DisplayVersion -eq $v) $(if ($props) { $props.DisplayVersion } else { '' })

        $bad = Get-ChildItem $app -Recurse -File | Where-Object { $forbidden -contains $_.Extension.ToLower() }
        Check '没夹带权重/媒体/用户数据' (-not $bad) (($bad | Select-Object -First 3).Name -join ',')
        $models = @(Get-ChildItem (Join-Path $app 'models') -Recurse -File -ErrorAction SilentlyContinue)
        Check 'models 只有 OCR 权重' ($models.Count -gt 0 -and -not ($models | Where-Object { $_.FullName -notlike '*\models\ocr\*' })) "$($models.Count) 个文件"
        $missing = $mustHave | Where-Object { -not (Test-Path (Join-Path $app $_)) }
        Check '关键件齐全' (-not $missing) ($missing -join ',')

        Say '      → 安装目录自检（清单 / PE 依赖 / 自带 Python / 侧车 / libmpv）…'
        & (Join-Path $root '.venv\Scripts\python.exe') 'scripts\check_dist.py' '--dir' $app '--version' $v '--installed' | Out-Host
        Check '安装目录自检全通过' ($LASTEXITCODE -eq 0)

        $player = Start-Isolated (Join-Path $app 'subplayer.exe') $app $env1
        $port = 0
        for ($i = 0; $i -lt 40 -and -not $port; $i++) {
            Start-Sleep -Milliseconds 1500
            $be = Get-CimInstance Win32_Process -Filter "Name='pythonw.exe'" -ErrorAction SilentlyContinue |
                Where-Object { $_.CommandLine -like "*$app*" -and $_.CommandLine -like '*uvicorn*' }
            if ($be) { $port = [int][regex]::Match($be.CommandLine, '--port\s+(\d+)').Groups[1].Value }
        }
        Check '后端自动起来' ($port -gt 0) "port $port"
        if (-not $port) { throw '后端没起来，看 .tmp 里的安装日志' }

        $base = "http://127.0.0.1:$port"
        $st = $null
        for ($i = 0; $i -lt 30 -and -not $st; $i++) {
            try { $st = Invoke-RestMethod "$base/api/status" -TimeoutSec 3 } catch { Start-Sleep -Seconds 1 }
        }
        Check '接口能应答' ([bool]$st -and [bool]$st.root)
        Check '状态接口指向本安装' ([bool]$st -and $st.root.TrimEnd('\').ToLower() -eq $app.ToLower()) $(if ($st) { $st.root } else { '' })

        $lib = (Invoke-RestMethod "$base/api/models/library").models
        $cohere = @($lib | Where-Object { $_.model -eq 'cohere-transcribe-2' })
        Check 'Cohere 模型在库且带大小' ($cohere.Count -eq 1 -and $cohere[0].bytes -gt 2000000000) `
            $(if ($cohere.Count -eq 1) { "$($cohere[0].bytes) B" } else { "条目 $($cohere.Count)" })
        $bs = @($lib | Where-Object { $_.model -eq 'bs-roformer' })
        Check 'BS-RoFormer-SW 分轨模型在库且为 GGUF' ($bs.Count -eq 1 -and $bs[0].bytes -eq 188281088 -and $bs[0].format -eq 'GGUF') `
            $(if ($bs.Count -eq 1) { "$($bs[0].bytes) B / $($bs[0].format) / $($bs[0].device)" } else { "条目 $($bs.Count)" })
        Check 'SCNet 旧入口已移除' (@($lib | Where-Object { $_.model -eq 'scnet-xl' }).Count -eq 0)
        Check '模型清单一条没下（新机状态）' ($lib.Count -ge 7 -and @($lib | Where-Object { $_.exists }).Count -eq 0) "$($lib.Count) 条"
        $leftScnet = @(Get-ChildItem $app -Recurse -Filter '*scnet*' -ErrorAction SilentlyContinue)
        Check '安装目录无 SCNet 旧文件残留' ($leftScnet.Count -eq 0) (($leftScnet | Select-Object -First 3).Name -join ',')

        $music = Invoke-RestMethod "$base/api/music/state"
        Check '音乐引擎在、权重缺' ($music.installed -and -not $music.weights -and $music.variants.Count -eq 0) "installed=$($music.installed) weights=$($music.weights)"
        $hint = ''
        try { Invoke-RestMethod "$base/api/music/service" -Method Post -Body '{"action":"start"}' -ContentType 'application/json' | Out-Null } catch { $hint = $_.ErrorDetails.Message }
        Check '缺权重给中文提示' ($hint -like '*权重*') $hint.Substring(0, [Math]::Min(40, $hint.Length))

        # -UseBasicParsing 不能省：5.1 默认走 IE 引擎解析，无交互会话里会一直卡住
        $tv = ((Invoke-WebRequest "$base/api/live/presets?kind=tv" -UseBasicParsing).Content -split '#EXTINF').Count - 1
        $radio = ((Invoke-WebRequest "$base/api/live/presets?kind=radio" -UseBasicParsing).Content -split '#EXTINF').Count - 1
        Check '电视/广播预置在' ($tv -gt 0 -and $radio -gt 0) "tv=$tv radio=$radio"

        $leaked = @(Get-ChildItem $appdata -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name)
        Check '用户数据写在隔离目录里' ($leaked -contains 'SubPlayer') ($leaked -join ',')

        # 升级路径：播放器还在跑的时候再覆盖安装一次
        Say '      → 升级路径：运行中覆盖安装 …'
        $p2 = Start-Process $setup -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART',
            "/DIR=$app", "/LOG=$work\upgrade.log" -PassThru -Wait
        Check '运行中覆盖安装返回 0' ($p2.ExitCode -eq 0) "$($p2.ExitCode)"
        $props = Get-ItemProperty $uninstKey -ErrorAction SilentlyContinue
        Check '覆盖后版本正确' ($props -and $props.DisplayVersion -eq $v) $(if ($props) { $props.DisplayVersion } else { '' })
        Check '覆盖后解释器完整' ((Test-Path (Join-Path $app 'vendor\python\pythonw.exe')) -and (Test-Path (Join-Path $app 'vendor\python\python313.dll')))
        Check '覆盖时旧播放器被收掉' (-not (Get-CimInstance Win32_Process -Filter "Name='subplayer.exe'" | Where-Object { $_.CommandLine -like "*$app*" }))
        Check '覆盖时旧后端被收掉' (-not (Get-CimInstance Win32_Process -Filter "Name='pythonw.exe'" | Where-Object { $_.CommandLine -like "*$app*" }))

        Say '      → 覆盖安装后目录自检 …'
        & (Join-Path $root '.venv\Scripts\python.exe') 'scripts\check_dist.py' '--dir' $app '--version' $v '--installed' | Out-Host
        Check '覆盖后目录自检全通过' ($LASTEXITCODE -eq 0)

        $player = Start-Isolated (Join-Path $app 'subplayer.exe') $app $env1
        $port2 = 0
        for ($i = 0; $i -lt 40 -and -not $port2; $i++) {
            Start-Sleep -Milliseconds 1500
            $be = Get-CimInstance Win32_Process -Filter "Name='pythonw.exe'" -ErrorAction SilentlyContinue |
                Where-Object { $_.CommandLine -like "*$app*" -and $_.CommandLine -like '*uvicorn*' }
            if ($be) { $port2 = [int][regex]::Match($be.CommandLine, '--port\s+(\d+)').Groups[1].Value }
        }
        $ok2 = $false
        if ($port2) {
            for ($i = 0; $i -lt 20 -and -not $ok2; $i++) {
                try { $ok2 = [bool](Invoke-RestMethod "http://127.0.0.1:$port2/api/status" -TimeoutSec 3).root } catch { Start-Sleep -Seconds 1 }
            }
        }
        Check '覆盖后后端还能起来' ($port2 -gt 0) "port $port2"
        Check '覆盖后接口能用' $ok2
    } finally {
        # 收尾：杀进程 → 卸载 → 回填记录与快捷方式，哪一步失败都要走完
        if ($player) { Stop-Process -Id $player.Id -Force -ErrorAction SilentlyContinue }
        Get-CimInstance Win32_Process -Filter "Name='subplayer.exe' or Name='pythonw.exe' or Name='yaoapp.exe'" -ErrorAction SilentlyContinue |
            Where-Object { $_.CommandLine -like "*$work*" } |
            ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
        Start-Sleep -Seconds 2
        $unins = Join-Path $app 'unins000.exe'
        if (Test-Path $unins) {
            try {
                Start-Process $unins -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait
                # Inno 卸载器会把自身复制到 %TEMP% 再干活，原进程先退出；
                # 不等临时进程收尾就回填记录，它随后删键会把本机卸载记录一起带走
                $deadline = (Get-Date).AddSeconds(90)
                while ((Get-Date) -lt $deadline) {
                    $busy = Get-CimInstance Win32_Process -Filter "Name='unins000.exe' OR Name LIKE '_iu%.tmp'" -ErrorAction SilentlyContinue |
                        Where-Object { ($_.ExecutablePath -and $_.ExecutablePath -like "$env:TEMP\*") -or ($_.CommandLine -like "*$work*") }
                    if (-not $busy -and -not (Test-Path $unins)) { break }
                    Start-Sleep -Milliseconds 500
                }
            } catch { Say "      ! 卸载测试副本失败（$($_.Exception.Message)）" }
        }
        if ($hadReg) {
            try { Restore-RegKey $uninstSub $backupReg } catch { Say "      ! 回填卸载记录失败，备份在 $backupReg（$($_.Exception.Message)）" }
        } else {
            [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree($uninstSub, $false)
        }
        if (Test-Path $backupLnk) {
            try {
                $same = (Test-Path $startMenu) -and
                    ((Get-FileHash -LiteralPath $backupLnk -Algorithm SHA256).Hash -eq (Get-FileHash -LiteralPath $startMenu -Algorithm SHA256).Hash)
                if (-not $same) {
                    New-Item -ItemType Directory -Force (Split-Path $startMenu) | Out-Null
                    Copy-Item -LiteralPath $backupLnk -Destination $startMenu -Force -ErrorAction Stop
                }
            } catch { Say "      ! 回填开始菜单快捷方式失败（$($_.Exception.Message)）" }
        }
    }

    $restored = Get-ItemProperty $uninstKey -ErrorAction SilentlyContinue
    $locBack = if ($restored -and $restored.InstallLocation) { $restored.InstallLocation.TrimEnd('\') } else { '' }
    Check '卸载记录已还原' ($restored -and $restored.DisplayVersion -eq $oldVer -and (-not $oldLoc -or $locBack -eq $oldLoc)) `
        "$oldVer/$oldLoc → $(if ($restored) { $restored.DisplayVersion } else { '' })/$locBack"
    if ($oldDir) {
        $newHash = if (Test-Path (Join-Path $oldDir 'subplayer.exe')) { (Get-FileHash (Join-Path $oldDir 'subplayer.exe') -Algorithm SHA256).Hash } else { '' }
        Check '本机已装版本没被改动' ($newHash -eq $oldHash) ($newHash.Substring(0, [Math]::Min(12, $newHash.Length)))
        $newCount = (Get-ChildItem $oldDir -Recurse -File -ErrorAction SilentlyContinue).Count
        Check '文件数一致' ($newCount -eq $oldCount) "$oldCount → $newCount"
    }
    Check '卸载已移除程序本体' (-not (Test-Path (Join-Path $app 'subplayer.exe')) -and -not (Test-Path (Join-Path $app 'unins000.exe')))

    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
    $failed = @($checks | Where-Object { -not $_.Ok })
    Say ("      共 {0} 项，{1} 通过" -f $checks.Count, ($checks.Count - $failed.Count))
    return ($failed.Count -eq 0)
}

# ------------------------------------------------------------------ 入口

if (-not $OnlyVerify) {
    Set-Version $Version
    Invoke-Build
    Invoke-Pack $Version
    $setup = Invoke-Installer $Version
}
if (-not (Test-Path $setup)) { throw "没有安装包：$setup" }

if ($NoVerify) { Say "完成：$setup"; return }

$ok = Test-Release $Version
Say ("{0}：{1}" -f $(if ($ok) { '验证通过' } else { '验证未通过' }), $setup)
if (-not $ok) { exit 1 }