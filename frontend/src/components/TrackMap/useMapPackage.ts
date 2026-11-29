import { useEffect, useRef, useState } from 'react'
import type { MapEvent } from '../../types/generated/MapEvent'
import type { MapPackage } from '../../types/generated/MapPackage'

const fiveMinutes = 300_000

export function useUpcomingEvent(enabled: boolean) {
  const [event, setEvent] = useState<MapEvent | null>(null)
  useEffect(() => {
    if (!enabled) return
    const controller = new AbortController()
    let timer: ReturnType<typeof setTimeout>
    async function load() {
      try {
        const response = await fetch('/api/maps/upcoming', { signal: controller.signal, cache: 'no-store' })
        if (response.ok) {
          const event: MapEvent | null = await response.json()
          if (!controller.signal.aborted) setEvent(event)
        }
      } catch {
        // Keep the last schedule selection across a temporary server disconnect.
      }
      if (!controller.signal.aborted) timer = setTimeout(load, fiveMinutes)
    }
    void load()
    return () => { controller.abort(); clearTimeout(timer) }
  }, [enabled])
  return enabled ? event : null
}

export type MapCatalogInfo = { source: string | null; publishedAt: string | null }
type Snapshot = { catalog: MapCatalogInfo; key: string; from: number; until: number; version: MapPackage | null; poll: number }

export function useMapPackage(year: number | null, circuitKey: number | null, frameUtc: string | null) {
  const key = year && circuitKey ? new URLSearchParams({ year: String(year), circuit_key: String(circuitKey) }).toString() : null
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null)
  const [poll, setPoll] = useState(0)
  const instant = frameUtc === null ? Date.now() : Date.parse(frameUtc)
  const current = snapshot?.key === key ? snapshot : null
  const inside = !!current && instant >= current.from && instant < current.until
  // A seek across a revision triggers an immediate load without fetching on every timing frame.
  const range = !current ? 'unknown' : inside ? 'inside'
    : instant < current.from ? 'before-' + current.from : 'after-' + current.until
  const requestedTime = useRef(frameUtc)
  requestedTime.current = frameUtc
  const checked = inside ? current.poll : null
  const isPreview = frameUtc === null
  useEffect(() => {
    if (!key || checked === poll) return
    const controller = new AbortController()
    const mapKey = key
    const at = requestedTime.current
    const query = new URLSearchParams(key)
    if (at) query.set('at', at)
    async function load() {
      try {
        const response = await fetch('/api/maps/layout?' + query, { signal: controller.signal, cache: 'no-store' })
        if (!response.ok && response.status !== 404) return
        const version: MapPackage | null = response.ok ? await response.json() : null
        if (version && (version.year !== year || version.circuit_key !== circuitKey)) return
        const next = response.headers.get('X-Next-Map-Revision')
        const from = version ? Date.parse(version.effective_from) : -Infinity
        const until = next ? Date.parse(next) : Infinity
        const requested = at ? Date.parse(at) : Date.now()
        if (!(from <= requested && requested < until) || controller.signal.aborted) return
        const catalog = {
          source: response.headers.get('X-Map-Catalog-Source'),
          publishedAt: response.headers.get('X-Map-Catalog-Published-At'),
        }
        setSnapshot({ key: mapKey, from, until, version, poll, catalog })
      } catch {
        // Keep a previously loaded revision only within its recorded validity interval.
      }
    }
    void load()
    return () => controller.abort()
  }, [key, year, circuitKey, poll, checked, range, isPreview])
  const until = current?.until ?? Infinity
  useEffect(() => {
    if (!key) return
    const remaining = isPreview && until > Date.now() ? until - Date.now() : Infinity
    const timer = setTimeout(() => setPoll((value) => value + 1), Math.min(remaining, fiveMinutes))
    return () => clearTimeout(timer)
  }, [key, poll, until, isPreview])
  return {
    version: inside ? current.version : null,
    catalog: inside ? current.catalog : null,
    allowArchive: inside && current.version === null && current.until === Infinity,
  }
}
