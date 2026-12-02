import type { Router } from 'vitepress'

const counterId = Number(import.meta.env.VITE_YANDEX_METRICA_ID)
const enabled = import.meta.env.PROD && Number.isSafeInteger(counterId) && counterId > 0
const referrerKey = 'rsdm-wiki-metrica-referrer'

export function preserveMetricaReferrer(destination: string) {
  if (!enabled) return

  try {
    sessionStorage.setItem(referrerKey, JSON.stringify({
      from: location.href.split('#')[0],
      to: new URL(destination, location.href).href.split('#')[0],
      referrer: document.referrer,
    }))
  } catch {
    // The language redirect still works when storage is disabled.
  }
}

function initialReferrer() {
  try {
    const stored = sessionStorage.getItem(referrerKey)
    if (stored) {
      sessionStorage.removeItem(referrerKey)
      const { from, to, referrer } = JSON.parse(stored)
      if (from === document.referrer && to === location.href.split('#')[0] && typeof referrer === 'string') {
        return referrer
      }
    }
  } catch {
    // Fall back to the browser referrer if storage is unavailable or invalid.
  }
  return document.referrer
}

export function startMetrica(router: Router) {
  if (!enabled) return

  const metrica = window as Window & { ym?: (...args: unknown[]) => void }
  const queue: unknown[][] = []
  metrica.ym = Object.assign((...args: unknown[]) => queue.push(args), { a: queue, l: Date.now() })
  metrica.ym(counterId, 'init', { defer: true, trackLinks: true, webvisor: false })

  const script = document.createElement('script')
  script.async = true
  script.src = 'https://mc.yandex.ru/metrika/tag.js'
  document.head.append(script)

  const referrer = initialReferrer()
  let previousUrl = ''
  const trackPageView = () => {
    const url = location.href.split('#')[0]
    if (url === previousUrl) return

    metrica.ym?.(counterId, 'hit', url, {
      referer: previousUrl || referrer,
      title: document.title,
    })
    previousUrl = url
  }

  trackPageView()
  router.onAfterRouteChange = trackPageView
}
