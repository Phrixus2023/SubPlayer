// subtrans 桌面外壳（Electron）
// 作用：1) 拖入文件时能拿到真实路径（webUtils.getPathForFile），不复制文件；
//      2) 需要时自动拉起本地 Python 后端；3) 关窗时收掉自己起的服务。
const { app, BrowserWindow, ipcMain, dialog } = require('electron')
const path = require('path')
const fs = require('fs')
const http = require('http')
const { spawn } = require('child_process')

const HOST = '127.0.0.1'
const PORT = Number(process.env.SUBT_PORT || 8765)
const ROOT = path.resolve(__dirname, '..')
const PY = path.join(ROOT, '.venv', 'Scripts', 'python.exe')
const LOG_DIR = path.join(ROOT, 'logs')

let win = null
let serverProc = null

function ping() {
  return new Promise((resolve) => {
    // 后端 /api/status 在模型服务未加载时也可能要 2-3 秒才响应（健康检查有拒连延迟），
    // 超时太短会把「服务其实在跑」误判成「没在跑」，接着抢端口失败、整个应用起不来
    const req = http.get({ host: HOST, port: PORT, path: '/api/status', timeout: 8000 }, (res) => {
      res.resume()
      resolve(res.statusCode === 200)
    })
    req.on('error', () => resolve(false))
    req.on('timeout', () => { req.destroy(); resolve(false) })
  })
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

async function ensureServer() {
  if (await ping()) return false
  const exe = fs.existsSync(PY) ? PY : 'python'
  fs.mkdirSync(LOG_DIR, { recursive: true })
  const logFd = fs.openSync(path.join(LOG_DIR, 'server.log'), 'a')
  serverProc = spawn(
    exe,
    ['-m', 'uvicorn', 'app.main:app', '--host', HOST, '--port', String(PORT)],
    { cwd: ROOT, windowsHide: true, stdio: ['ignore', logFd, logFd] }
  )
  // 自己拉起的进程退了（如端口被占）也继续探测一会儿：
  // 可能是响应较慢的外部服务在跑，ping 得通就算成功，别急着报错
  let graceAfterExit = 20
  for (let i = 0; i < 120; i++) {
    await sleep(500)
    if (await ping()) return true
    if (serverProc.exitCode !== null && --graceAfterExit <= 0) break
  }
  throw new Error('本地服务启动失败，请看 logs/server.log')
}

function createWindow() {
  win = new BrowserWindow({
    width: 1280,
    height: 900,
    minWidth: 960,
    minHeight: 640,
    backgroundColor: '#0f1115',
    title: 'subtrans',
    autoHideMenuBar: true,
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      spellcheck: false,
    },
  })

  win.loadURL(`http://${HOST}:${PORT}`)

  // 防止把文件拖进窗口时把页面导航走
  win.webContents.on('will-navigate', (e) => e.preventDefault())
  win.webContents.setWindowOpenHandler(({ url }) => {
    require('electron').shell.openExternal(url)
    return { action: 'deny' }
  })

  win.on('closed', () => { win = null })
}

const MEDIA_FILTERS = [
  {
    name: '视频 / 音频',
    extensions: ['mp4', 'mkv', 'avi', 'mov', 'flv', 'wmv', 'webm', 'ts', 'm2ts', 'm4v',
      'mpg', 'mpeg', 'mp3', 'wav', 'flac', 'm4a', 'aac', 'ogg', 'opus', 'wma', 'aiff'],
  },
  { name: '所有文件', extensions: ['*'] },
]

ipcMain.handle('pick-files', async () => {
  const r = await dialog.showOpenDialog(win, {
    title: '选择视频或音频文件',
    properties: ['openFile', 'multiSelections'],
    filters: MEDIA_FILTERS,
  })
  return r.canceled ? [] : r.filePaths
})

ipcMain.handle('app-info', () => ({ root: ROOT, port: PORT }))

const gotLock = app.requestSingleInstanceLock()
if (!gotLock) {
  app.quit()
} else {
  app.on('second-instance', () => {
    if (win) { if (win.isMinimized()) win.restore(); win.focus() }
  })

  app.whenReady().then(async () => {
    try {
      await ensureServer()
    } catch (e) {
      dialog.showErrorBox('subtrans', String(e.message || e))
      app.quit()
      return
    }
    createWindow()
    app.on('activate', () => { if (BrowserWindow.getAllWindows().length === 0) createWindow() })
  })

  app.on('window-all-closed', () => {
    if (serverProc && serverProc.exitCode === null) {
      try { serverProc.kill() } catch (e) { /* ignore */ }
    }
    app.quit()
  })
}
