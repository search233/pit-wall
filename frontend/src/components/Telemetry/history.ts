import { TimeRing } from '../../store/TimeRing'
import type { DriverState } from '../../types/generated/DriverState'
import type { Telemetry } from '../../types/generated/Telemetry'
type Waveform = [number[], ...(number | null)[][]]

type Channel = 'speed_kph' | 'throttle_pct' | 'brake_pct' | 'gear' | 'drs'
export const channels: Channel[][] = [
  ['speed_kph'],
  ['throttle_pct', 'brake_pct'],
  ['gear'],
  ['drs'],
]
export const windowMs = 60_000

export class TelemetryHistory {
  // WS publishes at 5 Hz (301 inclusive samples per minute at 1x).
  readonly samples = new TimeRing<{
    time: number
    cars: Map<string, Telemetry>
  }>(512, windowMs)
  private freshness = new Map<string, { utc: string | null; time: number }>()

  clear() {
    this.samples.clear()
    this.freshness.clear()
  }

  push(time: number, drivers: DriverState[]) {
    const last = this.samples.at(this.samples.length - 1)
    if (last && time < last.time) this.clear()
    const cars = new Map<string, Telemetry>()
    const freshness = new Map<string, { utc: string | null; time: number }>()
    for (const driver of drivers) {
      const t = driver.telemetry
      if (!t || driver.status === 'retired') continue
      const prior = this.freshness.get(driver.number)
      const stamp = t.utc && prior?.utc === t.utc ? prior : { utc: t.utc, time }
      freshness.set(driver.number, stamp)
      if (time - stamp.time <= 1500) cars.set(driver.number, t)
    }
    this.freshness = freshness
    this.samples.push({ time, cars })
  }

  select(a: string | null, b: string | null) {
    const x: number[] = []
    const plots: Waveform[] = channels.map((group) => [
      x,
      ...Array.from({ length: group.length * 2 }, (): (number | null)[] => []),
    ])
    let available = false
    for (const sample of this.samples.values()) {
      x.push(sample.time / 1000)
      channels.forEach((group, plot) => {
        let series = 1
        for (const id of [a, b]) {
          const telemetry = id ? sample.cars.get(id) : undefined
          for (const key of group) {
            const value = telemetry?.[key]
            const valid = typeof value === 'number' && Number.isFinite(value)
            if (valid) available = true
            const values: (number | null)[] = plots[plot][series++]
            values.push(valid ? value : null)
          }
        }
      })
    }
    return { plots, available, end: x.at(-1) ?? 0 }
  }
}
