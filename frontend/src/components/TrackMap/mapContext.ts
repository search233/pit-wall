import type { MapEvent } from '../../types/generated/MapEvent'
import type { PitWallFrame } from '../../types/generated/PitWallFrame'
import type { SourceMode } from '../../types/generated/SourceMode'

export function mapContext(frame: PitWallFrame | null, mode: SourceMode | undefined, upcoming: MapEvent | null, now: number) {
  const state = frame?.state
  const datedSession = state?.session_year && (state.circuit_short_name || state.circuit_key)
  // A fresh live session is authoritative even if the published calendar has changed.
  // A retained frame from last weekend must not put old cars on the upcoming preview.
  const sameCircuit = !!upcoming && upcoming.year === state?.session_year &&
    (upcoming.circuit_key != null && state.circuit_key != null
      ? upcoming.circuit_key === state.circuit_key : upcoming.venue === state.circuit_short_name)
  const sessionDate = state?.session_start_utc ?? frame?.source_utc ?? frame?.timestamp
  const day = 86_400_000
  const started = sessionDate ? Date.parse(sessionDate) : NaN
  const fp1 = upcoming ? Date.parse(upcoming.fp1_utc) : NaN
  const expiredWeekend = now - started > day && (!sameCircuit || started < fp1 - 2 * day)
  const previousRaceEnded = !!upcoming && !sameCircuit && now < fp1 && now - started > 4 * 60 * 60_000 &&
    state?.session_clock?.running !== true
  const staleMeeting = mode === 'live' && (expiredWeekend || previousRaceEnded)
  const awaitingFirstSession = mode === 'live' && sameCircuit && now < fp1 && !state?.session_clock?.running &&
    !state?.drivers.some((driver) => driver.mini_sector_passage || driver.coordinates)
  const preview = mode !== 'replay' && (!datedSession || staleMeeting || awaitingFirstSession)
  return {
    preview,
    name: preview ? upcoming?.venue ?? null : state?.circuit_short_name ?? (sameCircuit ? upcoming?.venue ?? null : null),
    year: preview ? upcoming?.year ?? null : state?.session_year ?? null,
    circuitKey: preview ? upcoming?.circuit_key ?? null : state?.circuit_key ?? null,
    meeting: preview ? upcoming?.meeting ?? null : state?.meeting_name ?? null,
    frame: preview ? null : frame,
  }
}
