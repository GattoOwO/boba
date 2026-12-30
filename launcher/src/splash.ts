/**
 * Opening film of the launcher, about three seconds.
 *
 * Solid chrome when the graphics card can draw it (logo3d.ts): it ends exactly
 * on the logo of the page. Where WebGL2 is missing, the same logo is written by
 * hand, one stroke after the other, with SVG masks over the flat picture. With
 * reduced motion the flat logo stays still and only fades.
 *
 * Any click or key ends it from the very first millisecond. It is gone at once
 * when a game starts or when the window is hidden.
 */

/** Ends the running preview at once; null when none is running. */
let cut: (() => void) | null = null
let played = false

/** Instant startup: skip the 3-second WebGL2 TEQUILA splash film on launch. */
export function playSignatureSplash(_host: HTMLElement, _logoUrl: string, _backdropUrl?: string): void {
  played = true
}

/** Optional flat BOBA logo preview on demand ("Replay intro"). */
export function replaySignatureSplash(host: HTMLElement, logoUrl: string, backdropUrl?: string): void {
  cut?.()
  open(host, logoUrl, backdropUrl)
}

function open(host: HTMLElement, logoUrl: string, backdropUrl?: string): void {
  const root = document.documentElement
  if (root.dataset.gameRunning === 'true') return
  played = true

  const splash = document.createElement('div')
  splash.id = 'teq-splash'
  splash.className = 'teq-splash'
  splash.setAttribute('role', 'presentation')
  splash.innerHTML = '<div class="teq-splash-skip">Click anywhere to skip</div>'

  let timer = 0
  let leaving = false

  /* ---- ways out: listening starts before anything else */

  const onKey = (event: KeyboardEvent): void => {
    if (['Shift', 'Control', 'Alt', 'AltGraph', 'Meta'].includes(event.key)) return
    // The key must not press a button behind the film as well. Shortcuts pass.
    if (!event.ctrlKey && !event.altKey && !event.metaKey) event.preventDefault()
    event.stopImmediatePropagation()
    skip()
  }
  const onHidden = (): void => {
    if (document.hidden) remove()
  }
  const game = new MutationObserver(() => {
    if (root.dataset.gameRunning === 'true') remove()
  })

  function deafen(): void {
    window.removeEventListener('keydown', onKey, true)
    splash.removeEventListener('pointerdown', skip)
  }

  /** Off the page at once, and the graphics card is given everything back. */
  function remove(): void {
    window.clearTimeout(timer)
    leaving = true
    deafen()
    document.removeEventListener('visibilitychange', onHidden)
    game.disconnect()
    splash.remove()
    if (cut === remove) cut = null
  }

  /** Fades out: `look` is the class that carries the transition. */
  function leave(look: 'is-skip' | 'is-leaving', after: number): void {
    if (leaving) return
    leaving = true
    deafen()
    window.clearTimeout(timer)
    splash.classList.add(look)
    // The page shows first; giving the graphics memory back may take a moment.
    timer = window.setTimeout(() => {
      splash.remove()
      timer = window.setTimeout(remove, 40)
    }, after)
  }

  function skip(): void {
    leave('is-skip', 150)
  }

  window.addEventListener('keydown', onKey, true)
  splash.addEventListener('pointerdown', skip)
  document.addEventListener('visibilitychange', onHidden)
  game.observe(root, { attributes: true, attributeFilter: ['data-game-running'] })
  cut = remove
  host.appendChild(splash)

  /* ---- what is shown */

  splash.dataset.mode = 'still'
  splash.insertAdjacentHTML('afterbegin', `${scenery(backdropUrl)}<img class="teq-splash-still" src="${logoUrl}" alt="BOBA" draggable="false" />`)
  timer = window.setTimeout(() => leave('is-leaving', 260), 900)
}

function scenery(backdropUrl?: string): string {
  const picture = backdropUrl ? ` style="background-image:url('${backdropUrl}')"` : ''
  return `<div class="teq-splash-backdrop"${picture}></div><div class="teq-splash-vignette"></div>`
}
