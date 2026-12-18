# 覆盖安装前，把还占着安装目录的旧进程收掉（安装程序在 PrepareToInstall 里调用）。
#
# 只杀路径在本安装目录下的进程：subplayer.exe / pythonw.exe / yaoapp.exe /
# audiocpp_server.exe / llama 侧车 / ffmpeg。按路径过滤，不会误伤用户别的 Python 工程。
param([Parameter(Mandatory = $true)][string]$Root)

$prefix = $Root.TrimEnd('\') + '\'
$names = @(
    'subplayer.exe', 'pythonw.exe', 'python.exe', 'yaoapp.exe',
    'audiocpp_server.exe', 'crispasr.exe', 'crispasr-quantize.exe',
    'llama-server.exe', 'llama-funasr-cli.exe', 'ffmpeg.exe', 'ffprobe.exe'
)

for ($i = 0; $i -lt 20; $i++) {
    $alive = 0
    foreach ($n in $names) {
        Get-CimInstance Win32_Process -Filter "Name='$n'" -ErrorAction SilentlyContinue |
            Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($prefix, 'OrdinalIgnoreCase') } |
            ForEach-Object {
                $alive++
                Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue
            }
    }
    if ($alive -eq 0) { break }
    Start-Sleep -Milliseconds 300
}