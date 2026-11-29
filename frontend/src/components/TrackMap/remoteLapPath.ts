import type { CircuitLayout } from '../../types/generated/CircuitLayout'
import type { Point } from './geometry'
import type { CalibratedLapPath } from './lapPath'

type Projection = { point: Point; offset: number }

function svgPath(points: readonly Point[]) {
  return 'M' + points.map(({ x, y }) => `${x},${y}`).join(' ')
}

function usableCounts(counts?: readonly number[] | null): counts is readonly number[] {
  return !!counts && counts.length === 3 && counts.every((n) => Number.isInteger(n) && n > 0 && n <= 128)
}

// All layers use one reference lap. Never place telemetry or marshals from this
// dataset on a separately scaled or rotated outline.
export function buildRemoteLapPath(data: CircuitLayout, circuitKey: number, year: number) {
  if (data.circuit_key !== circuitKey || !Number.isInteger(data.source_year) ||
      data.source_year < 1950 || data.source_year > year ||
      (data.layout_year != null && (data.layout_year < 1950 || data.layout_year > year)) ||
      data.track.length < 4 || data.track.length > 16384) return null
  const points = data.track
  if (points.some((p) => p.length !== 2 || !p.every((n) => Number.isFinite(n) && Math.abs(n) <= 1e7))) return null
  const rotation = (data.rotation ?? 0) * Math.PI / 180
  if (!Number.isFinite(rotation)) return null
  const cos = Math.cos(rotation), sin = Math.sin(rotation)
  const rotate = (x: number, y: number) => ({ x: x * cos - y * sin, y: -(x * sin + y * cos) })
  const rotated = points.map(([x, y]) => rotate(x, y))
  const xs = rotated.map((p) => p.x), ys = rotated.map((p) => p.y)
  const left = Math.min(...xs), top = Math.min(...ys)
  const width = Math.max(...xs) - left, height = Math.max(...ys) - top
  if (width <= 0 || height <= 0) return null
  const vertices = rotated.map(({ x, y }) => ({ x: x - left, y: y - top }))
  vertices.push(vertices[0])
  const distances = [0]
  for (let i = 1; i < vertices.length; i++) {
    distances.push(distances[i - 1] + Math.hypot(vertices[i].x - vertices[i - 1].x, vertices[i].y - vertices[i - 1].y))
  }
  const length = distances[vertices.length - 1]
  const sampledLength = distances[points.length - 1]
  if (length <= 0 || length - sampledLength > 0.02 * length) return null

  function nearest(x: number, y: number): Projection | null {
    if (!Number.isFinite(x) || !Number.isFinite(y)) return null
    const raw = rotate(x, y)
    const px = raw.x - left, py = raw.y - top
    let best: Projection | null = null
    for (let i = 1; i < vertices.length; i++) {
      const a = vertices[i - 1], b = vertices[i]
      const dx = b.x - a.x, dy = b.y - a.y, norm = dx * dx + dy * dy
      if (norm === 0) continue
      const t = Math.max(0, Math.min(1, ((px - a.x) * dx + (py - a.y) * dy) / norm))
      const point = { x: a.x + t * dx, y: a.y + t * dy }
      const offset = Math.hypot(px - point.x, py - point.y)
      if (!best || offset < best.offset) {
        best = { point, offset }
      }
    }
    return best && best.offset <= Math.hypot(width, height) * .025 ? best : null
  }

  const corners: CalibratedLapPath['corners'][number][] = []
  const names = new Set<string>()
  for (const marker of data.corners) {
    if (!Number.isInteger(marker.number) || marker.number <= 0 || !/^[a-z]{0,2}$/i.test(marker.letter)) continue
    const letter = marker.letter.toUpperCase(), label = marker.number + letter
    const pos = nearest(marker.x, marker.y)
    if (pos && !names.has(label)) {
      names.add(label)
      corners.push({ number: marker.number, letter, point: pos.point })
    }
  }

  // A current archive may contain a much older reference lap. Only this edition's
  // layout can receive positions. Race Control zone boundaries additionally need
  // a dated map revision, which an unversioned geometry archive cannot supply.
  const isCurrent = data.source_year === year && data.layout_year === year

  // An index denotes a mini-sector exit only on layouts whose ordered list
  // starts after the control line and ends at the reference lap's final sample.
  const exits = data.mini_sector_indexes
  const validExits = exits.length > 0 && exits[exits.length - 1] === points.length - 1 &&
    exits.every((n, i) => Number.isInteger(n) && n > (i === 0 ? 0 : exits[i - 1]) && n < points.length)
  function passageMethod(counts?: readonly number[] | null): 'indexed' | null {
    if (!isCurrent || !data.has_lap_origin || !usableCounts(counts)) return null
    const total = counts[0] + counts[1] + counts[2]
    return validExits && exits.length === total ? 'indexed' : null
  }
  function pointAtPassage(sector: number, segment: number, counts?: readonly number[] | null): Point | null {
    if (!usableCounts(counts) || !Number.isInteger(sector) || sector < 0 || sector > 2 ||
        !Number.isInteger(segment) || segment < 0 || segment >= counts[sector]) return null
    const method = passageMethod(counts)
    if (!method) return null
    const index = counts.slice(0, sector).reduce((a, b) => a + b, segment)
    return vertices[exits[index]]
  }

  const lap: CalibratedLapPath = { vertices, corners, flagZones: [], pointAtSector: () => null }
  return {
    outline: { name: String(circuitKey), path: svgPath(vertices), width, height },
    lap, layoutYear: data.layout_year, sourceYear: data.source_year, passageMethod, pointAtPassage,
    pointAtCoordinates(x: number, y: number) {
      if (!isCurrent || !nearest(x, y)) return null
      const p = rotate(x, y)
      return { x: p.x - left, y: p.y - top }
    },
  }
}
