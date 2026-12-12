import { expect, test } from 'bun:test'
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

test('compares lab GNOME with the selected Meron checkout and leaves stale snapshots alone during validation', () => {
  const dir = mkdtempSync(join(tmpdir(), 'features-'))
  try {
    const lab = join(dir, 'lab')
    const meron = join(dir, 'custom checkout')
    for (const path of ['docs', 'scripts/features', 'gnome/src']) mkdirSync(join(lab, path), { recursive: true })
    for (const path of [
      'meron-core/src', 'desktop/frontend/src', 'mobile/ui/src', 'mobile/shared/src',
      'mobile/android/src/main', 'mobile/ios/Meron',
    ]) mkdirSync(join(meron, path), { recursive: true })

    const script = join(lab, 'scripts/features/features.ts')
    copyFileSync(join(import.meta.dir, 'features.ts'), script)
    writeFileSync(join(lab, 'docs/features.yml'), `sections:
  - title: Mail
    features:
      - id: mail.archive
        title: Archive
        commands: [messages.archive]
`)
    writeFileSync(join(meron, 'meron-core/src/dispatch.rs'), '"messages.archive" => a(),\n"messages.delete" => d(),\n')
    writeFileSync(join(meron, 'desktop/frontend/src/app.ts'), 'invoke("messages.archive")')
    writeFileSync(join(lab, 'gnome/src/main.rs'), 'call("messages.delete")')
    const run = (command: string) => Bun.spawnSync([process.execPath, script, command], {
      cwd: dir,
      env: { ...process.env, MERON_DIR: meron },
    })
    const snapshot = () => readFileSync(join(lab, 'docs/features.md'), 'utf8')
    expect(run('generate').exitCode).toBe(0)
    const page = snapshot()
    expect(page).toContain('| Archive | ✓ | – | – |')
    expect(page).toContain('| `messages.delete` | – | ✓ | – |')
    expect(run('validate').exitCode).toBe(0)

    writeFileSync(join(meron, 'mobile/ui/src/App.kt'), 'call("messages.archive")')
    expect(run('validate').exitCode).toBe(1)
    expect(snapshot()).toBe(page)
    expect(run('generate').exitCode).toBe(0)
    expect(snapshot()).toContain('| Archive | ✓ | – | ✓ |')
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
