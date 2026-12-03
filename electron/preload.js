// 预加载脚本：把「文件对象 → 真实路径」的能力暴露给页面
const { contextBridge, ipcRenderer } = require('electron')

let webUtils = null
try {
  // Electron 32+ 才有 webUtils.getPathForFile
  webUtils = require('electron').webUtils
} catch (e) {
  webUtils = null
}

contextBridge.exposeInMainWorld('subtransDesktop', {
  isDesktop: true,
  hasPathApi: !!webUtils,
  pathForFile: (file) => {
    if (!webUtils || !file) return ''
    try {
      return webUtils.getPathForFile(file) || ''
    } catch (e) {
      return ''
    }
  },
  pickFiles: () => ipcRenderer.invoke('pick-files'),
  info: () => ipcRenderer.invoke('app-info'),
})
