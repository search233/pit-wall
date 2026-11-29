import { useEffect, useState } from 'react'
import { buildRemoteLapPath } from './remoteLapPath'

export type RemoteMap = NonNullable<ReturnType<typeof buildRemoteLapPath>>
type Result = { query: string; map: RemoteMap | null }

export function useCircuitLayout(year: number | null, circuitKey: number | null, meeting: string | null) {
  const query = year && circuitKey && meeting
    ? new URLSearchParams({ year: String(year), circuit_key: String(circuitKey), meeting }).toString()
    : null
  const [result, setResult] = useState<Result | null>(null)
  useEffect(() => {
    if (!query || !year || !circuitKey) return
    const request = { query, circuitKey, year }
    const controller = new AbortController()
    let retry: ReturnType<typeof setTimeout>
    async function load() {
      let map: RemoteMap | null = null
      let retryMs = 5 * 60_000
      try {
        const response = await fetch('/api/circuit-layout?' + request.query, { signal: controller.signal })
        if (response.ok) {
          map = buildRemoteLapPath(await response.json(), request.circuitKey, request.year)
        } else if (response.status === 404) {
          retryMs = 15 * 60_000
        }
      } catch {
        // A weekend may start before the archive is online. Keep the timing view usable.
      }
      if (controller.signal.aborted) return
      setResult((previous) => ({ query: request.query, map: map ?? (previous?.query === request.query ? previous.map : null) }))
      retry = setTimeout(load, map ? 30 * 60_000 : retryMs)
    }
    void load()
    return () => { controller.abort(); clearTimeout(retry) }
  }, [query, circuitKey, year])
  return { map: result?.query === query ? result?.map ?? null : null, loading: !!query && result?.query !== query }
}
