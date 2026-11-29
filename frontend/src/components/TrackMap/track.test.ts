import { expect, it } from 'vitest'
import { TrackHistory } from './track'
import { circuitOutline } from './outline'
import type { DriverState } from '../../types/generated/DriverState'
import type { PitWallFrame } from '../../types/generated/PitWallFrame'

function snapshot(
  time: number,
  x: number,
  lap: number,
  number = '44',
  measuredAt = time,
): PitWallFrame {
  const driver = {
    number,
    position: 1,
    status: 'racing',
    coordinates: { x, y: 10, z: 0, status: 'OnTrack', utc: null, session_time_ms: measuredAt },
  } as DriverState
  return {
    sequence: time,
    timestamp: '',
    timestamp_ms: time,
    pit_predictions: {},
    state: {
      session_name: null,
      session_year: null,
      circuit_short_name: null,
      circuit_key: null,
      meeting_name: null,
      session_clock: null,
      current_lap: lap,
      total_laps: null,
      flag: 'green',
      drivers: [driver],
      messages: [],
      sector_flags: {},
      weather: null,
    },
  }
}

it('places the pit ghost on the selected driver’s measured history at the requested loss', () => {
  const history = new TrackHistory()
  let previous: PitWallFrame | null = null
  for (let time = 0; time <= 30_000; time += 200) {
    const frame = snapshot(time, time / 10, 1)
    history.update(frame, previous)
    previous = frame
  }
  expect(history.ghost('44', 30_000 - 21_000)?.x).toBe(900)
  expect(history.ghost('44', 30_000 - 21_100)?.x).toBe(890)
  expect(history.ghost('4', 9000)).toBeNull()
  expect(history.ghost('44', -1)).toBeNull()
})

it('tracks age per car and expires old coordinates even on the first frame after a seek', () => {
  const history = new TrackHistory()
  const start = snapshot(0, 100, 1)
  history.update(start, null)
  const repeated = snapshot(1000, 100, 1, '44', 0)
  history.update(repeated, start)
  expect(history.cars.get('44')?.time).toBe(0)
  expect(history.ghost('44', 600)).toBeNull()

  const stale = snapshot(60_000, 100, 1, '44', 0)
  stale.state.drivers.push(...snapshot(60_000, 500, 1, '4').state.drivers)
  history.update(stale, repeated)
  expect(history.cars.has('44')).toBe(false)
  expect(history.ghost('44', 39_000)).toBeNull()
  expect(history.cars.get('4')?.time).toBe(60_000)
  const afterSeek = new TrackHistory()
  afterSeek.update(stale, null)
  expect(afterSeek.cars.has('44')).toBe(false)
})

it('interpolates between actual observations on each car’s own sample clock', () => {
  const history = new TrackHistory()
  const first = snapshot(120, 0, 1, '44', 100)
  const second = snapshot(320, 40, 1, '44', 300)
  history.update(first, null)
  history.update(second, first)
  expect(history.ghost('44', 200)?.x).toBe(20)
  expect(history.ghost('44', 310)).toBeNull()
})

it('estimates the line when the leader changes lap and starts a new path on reference switches', () => {
  const history = new TrackHistory()
  const first = snapshot(0, 10, 1)
  const crossing = snapshot(200, 50, 2)
  history.update(first, null)
  expect(history.finish).toBeUndefined()
  history.update(crossing, first)
  expect(history.finish?.map((p) => p.x)).toEqual([10, 50])
  history.update(snapshot(400, 100, 2, '4'), crossing)
  expect(history.trail.at(2)?.connected).toBe(false)
  expect(history.ghost('44', 300)).toBeNull()
})

it('rejects impossible historical motion and uses an observed position for sparse 20x samples', () => {
  const h = new TrackHistory()
  const first = snapshot(0, 10, 1)
  const sparse = snapshot(4000, 1810, 1)
  h.update(first, null)
  h.update(sparse, first)
  expect(h.ghost('44', 3100)?.x).toBe(1810)
  h.update(snapshot(4200, 6000, 1), sparse)
  expect(h.ghost('44', 4100)).toBeNull()
})

it('keeps the measured trail visible when car fixes lapse and ignores off-track zero placeholders', () => {
  const h = new TrackHistory()
  const first = snapshot(0, 30, 2)
  const next = snapshot(300, 80, 2)
  expect(h.coverage()).toBe('empty')
  h.update(first, null)
  expect(h.coverage()).toBe('locating')
  h.update(next, first)
  expect(h.coverage()).toBe('positions')
  h.update(snapshot(2500, 80, 2, '44', 300), next)
  expect(h.coverage()).toBe('trail')
  const invalid = snapshot(2600, 0, 2)
  Object.assign(invalid.state.drivers[0].coordinates!, { y: 0, status: 'OFFTRACK' })
  h.update(invalid, null)
  expect(h.cars.size).toBe(0)
  expect(h.trail.length).toBe(2)
})

it('only matches an offline outline for a known venue in a supported season', () => {
  const lusail = circuitOutline('Lusail', 2026)
  expect(lusail?.path.startsWith('M')).toBe(true)
  expect(circuitOutline('Losail', 2026)).toBe(lusail)
  expect(circuitOutline('Lusail International Circuit', 2026)).toBe(lusail)
  expect(circuitOutline('São Paulo', 2025)).toBe(circuitOutline('Interlagos', 2025))
  expect(circuitOutline('Madrid', 2025)).toBeNull()
  expect(circuitOutline('Lusail', 1990)).toBeNull()
  expect(circuitOutline('Lusail', null)).toBeNull()
  expect(circuitOutline('Synthetic race', 2026)).toBeNull()
})
