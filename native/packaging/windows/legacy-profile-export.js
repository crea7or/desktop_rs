// Reviewed renderer export for an isolated copy of the GitHub Desktop profile.
// Evaluate this file in the main application window, then call
// downloadDesktopNativeLegacyProfile() in the same renderer.
async function readDesktopNativeLegacyProfile() {
  const db = await new Promise((resolve, reject) => {
    const request = indexedDB.open('Database')
    request.onupgradeneeded = () => {
      request.transaction.abort()
    }
    request.onerror = () => reject(new Error('No existing GitHub Desktop repository database.'))
    request.onsuccess = () => resolve(request.result)
  })
  try {
    // Dexie multiplies application schema versions by ten.
    if (db.version < 10 || db.version > 110 || db.version % 10 !== 0 ||
        !['repositories', 'gitHubRepositories', 'owners'].every(name =>
          db.objectStoreNames.contains(name))) {
      throw new Error('Unsupported GitHub Desktop repository database schema.')
    }
    const rows = await new Promise((resolve, reject) => {
      const transaction = db.transaction('repositories', 'readonly')
      const store = transaction.objectStore('repositories')
      let result
      const count = store.count()
      count.onsuccess = () => {
        if (count.result > 2000) {
          transaction.abort()
          return
        }
        const request = store.getAll()
        request.onsuccess = () => { result = request.result }
      }
      transaction.oncomplete = () => resolve(result)
      transaction.onabort = transaction.onerror = () =>
        reject(new Error('Could not read the repository table, or it contains more than 2000 entries.'))
    })
    const lastSelected = Number(localStorage.getItem('last-selected-repository-id'))
    const stringOrNull = value => typeof value === 'string' ? value : null
    return {
      format: 1,
      source: 'github-desktop',
      indexed_db_version: db.version,
      last_selected: Number.isSafeInteger(lastSelected) && lastSelected > 0 ? lastSelected : null,
      repositories: rows.map(row => {
        if (!Number.isSafeInteger(row.id) || row.id <= 0 || typeof row.path !== 'string') {
          throw new Error('The source contains an invalid repository record.')
        }
        return {
          id: row.id,
          path: row.path,
          alias: stringOrNull(row.alias),
          missing: row.missing === true,
          git_dir: stringOrNull(row.gitDir),
          main_path: stringOrNull(row.mainWorktreePath),
          has_association: row.gitHubRepositoryID != null || !!row.login || !!row.accountEndpoint,
          has_workflow_state: !!row.workflowPreferences || !!row.isTutorialRepository ||
            row.lastStashCheckDate != null,
        }
      }),
      settings: {
        theme: localStorage.getItem('autoSwitchTheme') === 'true' ? 'system' : localStorage.getItem('theme'),
        tab_size: localStorage.getItem('tab-size'),
      },
    }
  } finally {
    db.close()
  }
}

async function downloadDesktopNativeLegacyProfile() {
  const exported = await readDesktopNativeLegacyProfile()
  const blob = new Blob([JSON.stringify(exported, null, 2)], { type: 'application/json' })
  if (blob.size > 8 * 1024 * 1024) {
    throw new Error('The legacy export exceeds 8 MiB.')
  }
  const url = URL.createObjectURL(blob)
  try {
    const link = document.createElement('a')
    link.href = url
    link.download = 'desktop-native-legacy.json'
    document.body.append(link)
    link.click()
    link.remove()
  } finally {
    setTimeout(() => URL.revokeObjectURL(url), 10_000)
  }
}
