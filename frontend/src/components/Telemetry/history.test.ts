import { expect, it } from 'vitest'
import { TimeRing } from '../../store/TimeRing'
import { TelemetryHistory } from './history'
import type { Telemetry } from '../../types/generated/Telemetry'
import type { DriverState } from '../../types/generated/DriverState'

function driver(
  number: string,
  speed: number,
  utc: string | null = null,
): DriverState {
  const telemetry: Telemetry = {
    speed_kph: speed,
    utc,
    brake_pct: 0,
    throttle_pct: 92,
    gear: 6,
    drs: null,
    rpm: null,
  }
  return { number, telemetry, status: 'racing' } as DriverState
}

it('wraps at capacity, replaces ties and searches in chronological order', () => {
  const ring = new TimeRing<{ time: number; n: number }>(3, 60_000)
  for (let n = 0; n < 7; n++) ring.push({ time: n, n })
  ring.push({ time: 6, n: 20 })
  expect([...ring.values()].map((s) => s.n)).toEqual([4, 5, 20])
  expect(ring.floor(3)).toBe(-1)
  expect(ring.at(ring.floor(5.5))?.n).toBe(5)
  expect(ring.at(3)).toBeUndefined()
  ring.push({ time: 3, n: 11 })
  expect([...ring.values()]).toEqual([{ time: 3, n: 11 }])
})

it.each([200, 4000])(
  'keeps only the last session minute across two hours at %i ms per frame',
  (step) => {
    const history = new TelemetryHistory()
    const drivers = [driver('44', 220)]
    for (let t = 0; t <= 7_200_000; t += step) history.push(t, drivers)
    expect(history.samples.length).toBe(60_000 / step + 1)
    expect(history.samples.at(0)?.time).toBe(7_140_000)
    history.push(42, [])
    expect(history.samples.length).toBe(1)
    expect(history.select('44', null).available).toBe(false)
  },
)

it('aligns all channels for either selection and preserves missing samples and true zeroes', () => {
  const h = new TelemetryHistory()
  h.push(100, [driver('44', 210), driver('4', 230)])
  h.push(300, [driver('4', 240)])
  const { plots, available } = h.select('4', '44')
  expect(available).toBe(true)
  expect(plots.every((data) => data[0] === plots[0][0])).toBe(true)
  expect(plots[0]).toEqual([
    [0.1, 0.3],
    [230, 240],
    [210, null],
  ])
  expect(plots[1]).toEqual([
    [0.1, 0.3],
    [92, 92],
    [0, 0],
    [92, null],
    [0, null],
  ])
  expect(plots[2][2]).toEqual([6, null])
  expect(plots[3][1]).toEqual([null, null])
  expect(h.select('77', null).available).toBe(false)
})

it('expires unchanged UTC samples and clears references on source change', () => {
  const h = new TelemetryHistory()
  const d = driver('44', 77, '2025-04-05T00:00:00Z')
  h.push(100, [d])
  h.push(2100, [d])
  expect(h.select('44', null).plots[0][1]).toEqual([77, null])
  h.clear()
  expect(h.select('44', null).available).toBe(false)
  h.push(5000, [d])
  expect(h.select('44', null).plots[0][1]).toEqual([77])
})
