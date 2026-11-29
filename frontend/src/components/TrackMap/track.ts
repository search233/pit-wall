import { TimeRing } from '../../store/TimeRing'
import type { PitWallFrame } from '../../types/generated/PitWallFrame'
import {
  adjacent,
  boundingBox,
  interpolate,
  plausibleMotion,
  position,
  type Sample,
} from './geometry'

interface TrailPoint extends Sample {
  connected: boolean
}
type Positions = Map<string, Sample>
export type MapCoverage = 'empty' | 'locating' | 'positions' | 'trail'

// Position and timing channels update independently. Measure age on the session
// clock so live delay, replay speed, pause and seek all use the same cutoff.
const maxPositionAgeMs = 1_500

export function positions(frame: PitWallFrame | null, onTrackOnly = false): Positions {
  const cars: Positions = new Map()
  if (!frame) return cars
  for (const driver of frame.state.drivers) {
    if (onTrackOnly && (driver.status === 'in_pit' || driver.status === 'pit_lane_start' ||
        driver.coordinates?.status?.toLowerCase() === 'offtrack')) continue
    const time = driver.coordinates?.session_time_ms
    if (time == null || time > frame.timestamp_ms || frame.timestamp_ms - time > maxPositionAgeMs)
      continue
    const point = position(driver)
    if (point) cars.set(driver.number, { ...point, time })
  }
  return cars
}

export class TrackHistory {
  readonly trail = new TimeRing<TrailPoint>(4096, 360_000)
  private readonly history = new Map<string, TimeRing<Sample>>()
  private reference = ''
  private lap: number | null = null
  private lastReference: Sample | undefined
  finish: [Sample, Sample] | undefined
  previous: Positions = new Map()
  cars: Positions = new Map()

  update(frame: PitWallFrame, previousFrame: PitWallFrame | null) {
    this.previous = positions(previousFrame)
    this.cars = positions(frame)
    for (const number of this.history.keys()) {
      if (!this.cars.has(number)) this.history.delete(number)
    }
    for (const [number, sample] of this.cars) {
      let series = this.history.get(number)
      if (!series) {
        series = new TimeRing<Sample>(512, 65_000)
        this.history.set(number, series)
      }
      series.push(sample)
    }

    const onTrack = frame.state.drivers.filter(
      (d) =>
        this.cars.has(d.number) &&
        d.status !== 'in_pit' &&
        d.status !== 'pit_lane_start' &&
        d.coordinates?.status?.toLowerCase() !== 'offtrack',
    )
    const leader = onTrack.find((d) => d.position === 1)
    const ref =
      onTrack.find((d) => d.number === this.reference) ?? leader ?? onTrack[0]
    const car = ref && this.cars.get(ref.number)
    const last = this.lastReference
    if (
      car &&
      (!last ||
        car.x !== last.x ||
        car.y !== last.y ||
        ref.number !== this.reference)
    ) {
      this.trail.push({
        ...car,
        connected:
          !!last && ref.number === this.reference && adjacent(last, car),
      })
    }
    const lap = frame.state.current_lap
    if (leader && lap !== null && this.lap !== null && lap === this.lap + 1) {
      const current = this.cars.get(leader.number)!
      const prior = this.previous.get(leader.number)
      if (
        prior &&
        adjacent(prior, current) &&
        (prior.x !== current.x || prior.y !== current.y)
      ) {
        this.finish = [prior, current]
      } else if (leader.number === this.reference) {
        // LapCount can arrive between two Position.z updates.
        const points = this.trail
        const a = points.at(points.length - 2),
          b = points.at(points.length - 1)
        if (a && b?.connected && frame.timestamp_ms - b.time < 1000)
          this.finish = [a, b]
      }
    }
    this.lap = lap
    this.lastReference = car
    this.reference = ref?.number ?? ''
  }

  coverage(): MapCoverage {
    if (!this.cars.size) return this.trail.length > 1 ? 'trail' : 'empty'
    return this.trail.length > 1 ? 'positions' : 'locating'
  }

  bounds() {
    return boundingBox([
      ...this.trail.values(),
      ...this.cars.values(),
      ...(this.finish ?? []),
    ])
  }

  ghost(number: string, target: number) {
    const series = this.history.get(number)
    if (!series) return null
    const i = series.floor(target)
    const a = series.at(i)
    if (!a) return null
    if (a.time === target) return a
    const b = series.at(i + 1)
    if (!b || !plausibleMotion(a, b)) return null
    // Sparse accelerated replay: use the closest observed position instead of
    // drawing an imaginary path across a chicane.
    if (!adjacent(a, b)) return target - a.time < b.time - target ? a : b
    return interpolate(a, b, (target - a.time) / (b.time - a.time))
  }
}
