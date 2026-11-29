import type { DriverState } from '../../types/generated/DriverState'
import type { PitWallFrame } from '../../types/generated/PitWallFrame'
import type { Point } from './geometry'

export const passageLifetimeMs = 20_000

type Passage = NonNullable<DriverState['mini_sector_passage']>

export function recentPassage(driver: DriverState, frameTime: number): Passage | null {
  const event = driver.mini_sector_passage
  if (!event || !Number.isFinite(frameTime) || !Number.isFinite(event.timestamp_ms)
    || event.timestamp_ms > frameTime || frameTime - event.timestamp_ms > passageLifetimeMs
    || (driver.status !== 'racing' && driver.status !== 'unclassified')) return null
  const { sector_index: sector, segment_index: segment, segments_per_sector: counts } = event
  if (!Number.isInteger(sector) || sector < 0 || sector > 2 || !Array.isArray(counts)) return null
  const count = counts[sector]
  return Number.isInteger(count) && count > 0 && Number.isInteger(segment) && segment >= 0 && segment < count
    ? event : null
}

export type PassageGroup = {
  sector: number
  segment: number
  count: number
  fraction: number
  drivers: DriverState[]
}

export function groupPassages(frame: PitWallFrame | null) {
  const groups = new Map<string, PassageGroup>()
  if (!frame || frame.state.flag === 'red') return []
  for (const driver of frame.state.drivers) {
    const event = recentPassage(driver, frame.timestamp_ms)
    if (!event) continue
    const { sector_index: sector, segment_index: segment, segments_per_sector: counts } = event
    const count = counts[sector]
    const key = `${sector}/${segment}/${count}`
    const existing = groups.get(key)
    if (existing) existing.drivers.push(driver)
    else groups.set(key, { sector, segment, count, fraction: (segment + 1) / count, drivers: [driver] })
  }
  return [...groups.values()]
}

export function reportedFlags(frame: PitWallFrame | null) {
  return Object.entries(frame?.state.sector_flags ?? {}).map(([key, flag]) => {
    const number = Number(key)
    return { number, flag, description: number + ' 区' + (flag === 'double_yellow' ? '双黄旗' : '黄旗') }
  })
}

export const plotWidth = 300
export const plotHeight = 204
const inset = 24
const schematicStart = 36
const schematicLength = plotWidth - schematicStart - 15

export function schematicPoint(sector: number, fraction: number): Point {
  return { x: schematicStart + fraction * schematicLength, y: 43 + sector * 59 }
}

export function outlineTransform(width: number, height: number, viewHeight = plotHeight) {
  const scale = Math.min((plotWidth - 2 * inset) / width, Math.max(1, viewHeight - 2 * inset) / height)
  return { scale, x: (plotWidth - width * scale) / 2, y: (viewHeight - height * scale) / 2 }
}

export type PlotMarker = {
  group: PassageGroup
  point: Point
  label: string
  color: string
  focused: boolean
}

// Keep hit points fixed. Only their short labels move to avoid obscuring nearby cars.
export type LabelBox = Point & { w: number; h: number }

export function markerLabels<T extends Pick<PlotMarker, 'point' | 'label' | 'focused'>>(markers: T[], viewHeight = plotHeight, reserved: readonly LabelBox[] = []) {
  const occupied = markers.map(({ point: { x, y } }) => ({ x: x - 6, y: y - 6, w: 12, h: 12 }))
  occupied.push(...reserved)
  const result = new Map<T, Point>()
  for (const marker of [...markers].sort((a, b) => Number(b.focused) - Number(a.focused))) {
    const { x, y } = marker.point
    const w = marker.label.length * 6.7 + 2
    const candidates = [
      { x: x + 9, y: y - 6 }, { x: x - w - 9, y: y - 6 },
      { x: x - w / 2, y: y - 21 }, { x: x - w / 2, y: y + 10 },
    ]
    const spot = candidates.find((p) => p.x >= 2 && p.y >= 1
      && p.x + w <= plotWidth - 2 && p.y + 12 <= viewHeight
      && !occupied.some((b) => p.x < b.x + b.w + 1 && p.x + w + 1 > b.x
        && p.y < b.y + b.h + 1 && p.y + 13 > b.y))
    if (spot) {
      occupied.push({ ...spot, w, h: 12 })
      result.set(marker, { x: spot.x, y: spot.y + 10 })
    }
  }
  return result
}
