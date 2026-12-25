import { confirmAction } from '../confirm'
import { icons } from '../controls'
import { setNotice } from '../feedback'
import { t } from '../i18n'
import { saveConfig } from '../persistence'
import { el, formatBytes, formatDuration, replaceContent, tx } from '../render'
import { state } from '../state'
import { type AnyxProgress, type AnyxStatus } from '../types'
import { esc } from '../ui'
import { invoke } from '@tauri-apps/api/core'

import './anyx.css'

function storageBadgeHtml(kind: AnyxStatus['storageKind'] | undefined): string {
  if (kind === 'ssd') {
    return `<span class="runtime-tag anyx-tag-ssd">${icons.check}${tx('SSD detected')}</span>`
  }
  if (kind === 'hdd') {
    return `<span class="runtime-tag anyx-tag-hdd">${icons.warn}${tx('HDD detected (~4–4.5h)')}</span>`
  }
  return ''
}

function renderAnyxMarkup(): string {
  const st = state.anyxStatus
  const prog = state.anyxProgress
  const busy = !!prog?.active || !!st?.busy
  const locked = busy || state.anyxLoading || !!state.process?.active || state.updateInstalling || state.runtimeBusy
  const aotEnabled = !!state.config?.launch?.anyxAot
  const mipCapEnabled = !!state.config?.launch?.anyxMipCap8gb
  const hasPack = !!st && (st.layerAReady || st.layerBReady)

  const cliText = state.anyxLoading && !st
    ? tx('Checking…')
    : !st
      ? tx('Not checked')
      : st.exeFound
        ? tx('Ready')
        : tx('anyx-aot.exe missing')
  const cliClass = st?.exeFound ? 'ok' : st ? 'warn' : ''

  const layerAText = !st
    ? tx('—')
    : st.layerAReady
      ? `${st.layerAShaders.toLocaleString()} ${tx('shaders')} · ${formatBytes(st.layerABytes)}`
      : tx('Not built')
  const layerAClass = st?.layerAReady ? 'ok' : ''

  let layerBText = tx('—')
  let layerBClass = ''
  if (st) {
    if (st.layerBReady) {
      const drvNote = st.layerBDriverMatches
        ? tx('Matches driver')
        : st.liveDriver
          ? tx('Driver changed — rebuild Layer B')
          : st.layerBDriver
      layerBText = `${st.layerBBlobs.toLocaleString()} ${tx('blobs')} · ${formatBytes(st.layerBBytes)} · ${drvNote}`
      layerBClass = st.layerBDriverMatches ? 'ok' : 'warn'
    } else {
      layerBText = tx('Not built')
    }
  }

  const isHdd = st?.storageKind === 'hdd'
  const advisoryClass = isHdd ? 'anyx-advisory is-hdd' : 'anyx-advisory'
  const advisoryBody = isHdd
    ? tx('HDD detected on your Shader Cache drive. Packing ~900,000 pipeline blobs on an HDD will take approximately 4 to 4.5 hours. Moving your Cache Directory to an SSD is strongly recommended for much faster packing and shader loading.')
    : tx('Experimental pre-compiler for AMD RDNA 2 / 8 GB GPUs. An SSD is strongly recommended for fast packing and instant PSO lookup. If you run the full PSO pack on a mechanical HDD, expect it to take approximately 4 to 4.5 hours.')

  const done = prog?.done
  const total = prog?.total
  const hasRatio = done != null && total != null && total > 0
  const pct = hasRatio ? Math.min(100, Math.round((Math.min(done, total) / total) * 100)) : null
  const elapsedMs = busy && state.anyxStartedAt ? Math.max(0, Date.now() - state.anyxStartedAt) : 0
  const etaText = busy && hasRatio && done > 0 && done < total && elapsedMs > 2000
    ? tx('Est. {0} left', formatDuration(Math.ceil((elapsedMs * (total - done)) / done / 1000) * 1000))
    : busy && elapsedMs > 0
      ? tx('Elapsed {0}', formatDuration(elapsedMs))
      : ''

  const canBuild = !locked && !!st?.exeFound && !!st?.sourceCacheReady
  const prereqHint = st && !st.exeFound
    ? tx('Place anyx-aot.exe next to vodka.exe to enable AnyX AOT builds.')
    : st && !st.sourceCacheReady
      ? tx('Run Prepare Shaders or play the game briefly first so cache/pipelines exists.')
      : ''

  return `
    <section class="anyx-card" aria-labelledby="anyx-heading">
      <div class="card-head anyx-head">
        <div class="anyx-title-group">
          <h2 class="card-title" id="anyx-heading">${tx('AnyX AOT Cache')}</h2>
          <span class="runtime-tag anyx-tag-exp">${tx('Experimental')}</span>
          ${storageBadgeHtml(st?.storageKind)}
        </div>
        <button type="button" class="btn sm ghost" data-anyx-action="refresh"${busy || state.anyxLoading ? ' disabled' : ''}>
          ${icons.refresh}<span>${tx('Refresh')}</span>
        </button>
      </div>

      <div class="${advisoryClass}" role="note">
        <span class="anyx-advisory-icon" aria-hidden="true">${icons.warn}</span>
        <p>${advisoryBody}</p>
      </div>

      <dl class="anyx-stats">
        <div>
          <dt>${tx('AnyX CLI')}</dt>
          <dd class="${cliClass}">${cliText}</dd>
        </div>
        <div>
          <dt>${tx('Layer A · DXIL Shaders')}</dt>
          <dd class="${layerAClass}">${layerAText}</dd>
        </div>
        <div>
          <dt>${tx('Layer B · AMD PSO Blobs')}</dt>
          <dd class="${layerBClass}">${layerBText}</dd>
        </div>
      </dl>

      <div class="anyx-toggles">
        <label class="anyx-toggle-row">
          <input type="checkbox" data-anyx-toggle="anyxAot"${aotEnabled ? ' checked' : ''}${busy ? ' disabled' : ''}>
          <span>
            <strong>${tx('Use AnyX AOT Cache on Play')}</strong>
            <small>${tx('Loads packed DXIL + AMD PSO blobs before NTFS disk lookup. Falls back silently on any miss or driver update.')}</small>
          </span>
        </label>
        <label class="anyx-toggle-row">
          <input type="checkbox" data-anyx-toggle="anyxMipCap8gb"${mipCapEnabled ? ' checked' : ''}${busy ? ' disabled' : ''}>
          <span>
            <strong>${tx('8 GB Selective Mip-Cap (Experimental)')}</strong>
            <small>${tx('Skips mip 0 on oversized 2K/4K BC1/BC3/BC7 world textures to widen 8 GB VRAM headroom. Protects UI, HUD, fonts, LUTs, and normal maps.')}</small>
          </span>
        </label>
      </div>

      <div class="anyx-controls">
        <label class="anyx-field">
          <span>${tx('Scope')}</span>
          <select class="select" data-anyx-option="mode"${busy ? ' disabled' : ''}>
            <option value="drawn"${state.anyxMode === 'drawn' ? ' selected' : ''}>${tx('Drawn (Recommended for 8 GB)')}</option>
            <option value="full"${state.anyxMode === 'full' ? ' selected' : ''}>${tx('Full (All cached shaders)')}</option>
          </select>
        </label>
        <label class="anyx-field">
          <span>${tx('Layer B PSO Pack')}</span>
          <select class="select" data-anyx-option="packBlobs"${busy ? ' disabled' : ''}>
            <option value="drawn"${state.anyxPackBlobs === 'drawn' ? ' selected' : ''}>${tx('Active Drawn PSOs (Fast O(K) · Recommended)')}</option>
            <option value="all"${state.anyxPackBlobs === 'all' ? ' selected' : ''}>${tx('Pack AMD PSO Blobs (Fastest startup · SSD recommended)')}</option>
            <option value="none"${state.anyxPackBlobs === 'none' ? ' selected' : ''}>${tx('Layer A DXIL only (Fast · ~1–2 min)')}</option>
          </select>
        </label>
      </div>

      ${prereqHint ? `<p class="anyx-hint">${prereqHint}</p>` : ''}

      <div class="anyx-actions">
        ${busy
          ? `<button type="button" class="btn sm danger" data-anyx-action="cancel">${icons.close}<span>${tx('Cancel build')}</span></button>`
          : `<button type="button" class="btn sm primary" data-anyx-action="build"${canBuild ? '' : ' disabled'}>${icons.download}<span>${hasPack ? tx('Rebuild AnyX Pack') : tx('Build AnyX Pack')}</span></button>`}
        <button type="button" class="btn sm" data-anyx-action="verify"${!locked && hasPack && !!st?.exeFound ? '' : ' disabled'}>${icons.shieldCheck}<span>${tx('Verify')}</span></button>
        <button type="button" class="btn sm ghost" data-anyx-action="open-folder"${hasPack ? '' : ' disabled'}>${icons.folder}<span>${tx('Open folder')}</span></button>
        <button type="button" class="btn sm ghost" data-anyx-action="clear"${!locked && hasPack ? '' : ' disabled'}>${icons.revert}<span>${tx('Delete pack')}</span></button>
      </div>

      ${busy ? `
      <div class="anyx-progress" role="status" aria-live="polite">
        <div class="anyx-progress-meta">
          <span>${esc(prog?.message || t('Building AnyX AOT pack…'))}</span>
          <span>${pct != null ? `${pct}%` : '…'}${etaText ? ` · ${esc(etaText)}` : ''}</span>
        </div>
        <div class="progress-track${pct == null ? ' indeterminate' : ''}">
          <div class="progress-fill" style="width:${pct != null ? `${pct}%` : '34%'}"></div>
        </div>
      </div>` : ''}

      ${!busy && state.anyxResult ? `
      <p class="anyx-result${state.anyxResult.error ? ' is-error' : ''}" role="status">${esc(state.anyxResult.text)}</p>` : ''}

      ${st?.outDir ? `<div class="anyx-dir"><bdi dir="ltr" title="${esc(st.outDir)}">${esc(st.outDir)}</bdi></div>` : ''}
    </section>
  `
}

export function drawAnyxSection(): void {
  const host = el('anyx-section')
  if (!host) return
  replaceContent(host, renderAnyxMarkup())
}

export async function refreshAnyxStatus(): Promise<void> {
  if (!state.config || state.anyxLoading) return
  state.anyxLoading = true
  drawAnyxSection()
  try {
    state.anyxStatus = await invoke<AnyxStatus>('anyx_status', { config: state.config })
  } catch (error) {
    state.anyxResult = { text: String(error), error: true }
  } finally {
    state.anyxLoading = false
    drawAnyxSection()
  }
}

export function handleAnyxProgress(progress: AnyxProgress): void {
  state.anyxProgress = progress
  if (progress.active) {
    if (state.anyxStartedAt == null) state.anyxStartedAt = Date.now()
    state.anyxResult = undefined
  } else {
    state.anyxStartedAt = null
    state.anyxResult = {
      text: progress.message,
      error: progress.failed,
    }
    setNotice(progress.message, progress.failed)
    void refreshAnyxStatus()
  }
  drawAnyxSection()
}

export async function toggleAnyxSetting(key: 'anyxAot' | 'anyxMipCap8gb', checked: boolean): Promise<void> {
  state.config.launch[key] = checked
  const label = key === 'anyxAot' ? t('AnyX AOT Cache') : t('AnyX 8 GB Selective Mip-Cap')
  await saveConfig(`${label}: ${checked ? t('On') : t('Off')}`)
  drawAnyxSection()
}

export function setAnyxOption(option: 'mode' | 'packBlobs', value: string): void {
  if (option === 'mode' && (value === 'drawn' || value === 'full')) {
    state.anyxMode = value
  } else if (option === 'packBlobs' && (value === 'drawn' || value === 'all' || value === 'none')) {
    state.anyxPackBlobs = value
  }
  drawAnyxSection()
}

export async function runAnyxAction(action: string): Promise<void> {
  switch (action) {
    case 'refresh':
      await refreshAnyxStatus()
      break
    case 'build': {
      const packingBlobs = state.anyxPackBlobs === 'all'
      const isHdd = state.anyxStatus?.storageKind === 'hdd'
      if (packingBlobs) {
        const heading = isHdd
          ? t('Build AnyX AOT pack on HDD (~4–4.5 hours)?')
          : t('Build AnyX AOT pack (Experimental)?')
        const body = isHdd
          ? `<p>${tx('Your Shader Cache Directory is on a mechanical HDD. Packing ~900,000 AMD pipeline blobs on an HDD will take approximately 4 to 4.5 hours.')}</p><p>${tx('Moving your Cache Directory to an SSD is strongly recommended. You can also choose "Layer A DXIL only" (~1–2 min) or cancel at any time.')}</p>`
          : `<p>${tx('This experimental tool translates cached shaders (Layer A) and packs AMD PSO blobs into a single fast lookup file (Layer B, ~850 MB).')}</p><p>${tx('An SSD is strongly recommended. On a mechanical HDD, packing all PSO blobs takes approximately 4 to 4.5 hours. Progress streams live here and in Logs, and you can cancel at any time.')}</p>`
        const ok = await confirmAction(heading, body, t('Start build'))
        if (!ok) return
      }
      state.anyxResult = undefined
      state.anyxStartedAt = Date.now()
      try {
        await invoke('anyx_build', {
          config: state.config,
          request: { mode: state.anyxMode, packBlobs: state.anyxPackBlobs },
        })
      } catch (error) {
        state.anyxStartedAt = null
        state.anyxResult = { text: String(error), error: true }
        setNotice(error, true)
      }
      drawAnyxSection()
      break
    }
    case 'verify': {
      state.anyxResult = undefined
      state.anyxLoading = true
      drawAnyxSection()
      try {
        const summary = await invoke<string>('anyx_verify', { config: state.config })
        state.anyxResult = { text: summary, error: false }
        setNotice(summary)
      } catch (error) {
        state.anyxResult = { text: String(error), error: true }
        setNotice(error, true)
      } finally {
        state.anyxLoading = false
        await refreshAnyxStatus()
      }
      break
    }
    case 'cancel':
      await invoke('anyx_cancel')
      break
    case 'open-folder':
      try {
        await invoke('anyx_open_folder', { config: state.config })
      } catch (error) {
        setNotice(error, true)
      }
      break
    case 'clear': {
      const ok = await confirmAction(
        t('Delete AnyX AOT pack?'),
        `<p>${tx('Removes only the generated anyx-aot folder inside your Cache Directory. Your standard VODKA shader cache and saves are not affected.')}</p>`,
        t('Delete pack'),
      )
      if (!ok) return
      try {
        await invoke('anyx_clear', { config: state.config })
        state.anyxResult = { text: t('AnyX AOT pack deleted.'), error: false }
        setNotice(t('AnyX AOT pack deleted.'))
        await refreshAnyxStatus()
      } catch (error) {
        state.anyxResult = { text: String(error), error: true }
        setNotice(error, true)
        drawAnyxSection()
      }
      break
    }
  }
}
