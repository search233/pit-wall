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

export class TrackHistory {
  readonly trail = new TimeRing<TrailPoint>(4096, 360_000)
  private readonly history = new TimeRing<{ time: number; cars: Positions }>(
    512,
    65_000,
  )
  private reference = ''
  private lap: number | null = null
  private lastReference: Sample | undefined
  finish: [Sample, Sample] | undefined
  previous: Positions = new Map()
  cars: Positions = new Map()

  update(frame: PitWallFrame, previousFrame: PitWallFrame | null) {
    this.previous = new Map()
    for (const driver of previousFrame?.state.drivers ?? []) {
      const p = position(driver)
      if (p)
        this.previous.set(driver.number, {
          ...p,
          time: previousFrame!.timestamp_ms,
        })
    }
    this.cars = new Map()
    for (const driver of frame.state.drivers) {
      const p = position(driver)
      if (p) this.cars.set(driver.number, { ...p, time: frame.timestamp_ms })
    }
    this.history.push({ time: frame.timestamp_ms, cars: this.cars })

    const onTrack = frame.state.drivers.filter(
      (d) =>
        this.cars.has(d.number) &&
        d.status !== 'in_pit' &&
        d.status !== 'pit_lane_start' &&
        d.coordinates?.status !== 'OffTrack',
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
        if (a && b?.connected && current.time - b.time < 1000)
          this.finish = [a, b]
      }
    }
    this.lap = lap
    this.lastReference = car
    this.reference = ref?.number ?? ''
  }

  bounds() {
    return boundingBox([
      ...this.trail.values(),
      ...this.cars.values(),
      ...(this.finish ?? []),
    ])
  }

  ghost(number: string, target: number) {
    const i = this.history.floor(target)
    const a = this.history.at(i)?.cars.get(number)
    if (!a) return null
    if (a.time === target) return a
    const b = this.history.at(i + 1)?.cars.get(number)
    if (!b || !plausibleMotion(a, b)) return null
    // Sparse accelerated replay: use the closest observed position instead of
    // drawing an imaginary path across a chicane.
    if (!adjacent(a, b)) return target - a.time < b.time - target ? a : b
    return interpolate(a, b, (target - a.time) / (b.time - a.time))
  }
}
