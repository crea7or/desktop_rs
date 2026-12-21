const { app, BrowserWindow } = require('electron')
const fs = require('node:fs')
const path = require('node:path')

// Arguments after the Electron app path are controlled by windows-release.ps1.
const [mode, root, fixture, exporter] = process.argv.slice(2)
app.setPath('userData', path.join(root, mode === 'seed' ? 'electron-source' : 'electron-copy'))
app.commandLine.appendSwitch('disable-background-networking')
app.commandLine.appendSwitch('disable-component-update')

app.whenReady().then(async () => {
  const window = new BrowserWindow({
    show: false,
    webPreferences: { contextIsolation: true, nodeIntegration: false },
  })
  await window.loadFile(path.join(root, 'legacy-fixture.html'))
  if (mode === 'seed') {
    const rows = JSON.parse(fs.readFileSync(fixture, 'utf8'))
    await window.webContents.executeJavaScript(
      '(' + async function seed(repositories) {
        await new Promise((resolve, reject) => {
          const request = indexedDB.open('Database', 110)
          request.onupgradeneeded = () => {
            const store = request.result.createObjectStore('repositories', {
              keyPath: 'id', autoIncrement: true,
            })
            store.createIndex('path', 'path', { unique: true })
            request.result.createObjectStore('gitHubRepositories', { keyPath: 'id' })
            request.result.createObjectStore('owners', { keyPath: 'id' })
            for (const row of repositories) store.add(row)
          }
          request.onsuccess = () => { request.result.close(); resolve() }
          request.onerror = () => reject(request.error)
        })
        localStorage.setItem('last-selected-repository-id', '2')
        localStorage.setItem('theme', 'dark')
        localStorage.setItem('tab-size', '8')
        localStorage.setItem('token', 'phase09-synthetic-nonexported-token')
        localStorage.setItem('commit-message-draft', 'phase09-synthetic-nonexported-draft')
      } + ')(' + JSON.stringify(rows) + ')')
  } else if (mode === 'export') {
    const script = fs.readFileSync(exporter, 'utf8')
    const result = await window.webContents.executeJavaScript(
      script + '\nreadDesktopNativeLegacyProfile()')
    fs.writeFileSync(fixture, JSON.stringify(result, null, 2), { flag: 'wx' })
  } else {
    throw new Error('Unknown fixture action')
  }
  app.quit()
}).catch(error => {
  console.error(error)
  app.exit(1)
})
