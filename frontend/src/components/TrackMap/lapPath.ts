import type { MapPackage } from '../../types/generated/MapPackage'
import type { Point } from './geometry'
import { circuitOutline } from './outline'

type Outline = { name: string; path: string }
type LapMarker = { number: number; fraction: number }
type Markers = {
  corners: readonly LapMarker[]
  flagZones: readonly { number: number; start: number; end: number }[]
}
const outlineRevision = 'fda4a2f74728fa033c81ba8d3b628966a4a095d2'
// Identification only. The server resolves the geometry and its publication eligibility.
const knownEditions = [
  { year: 2026, circuit_key: 49, venue: 'Shanghai' },
  { year: 2026, circuit_key: 150, venue: 'Lusail' },
  { year: 2026, circuit_key: 14, venue: 'São Paulo' },
]

export interface CalibratedLapPath {
  corners: readonly { number: number; letter?: string; point: Point }[]
  flagZones: readonly { number: number; path: string }[]
  vertices: readonly Point[]
  pointAtSector(sectorIndex: number, fraction: number): Point | null
}

// The bundled Mx,y x,y … paths are closed polylines in viewBox coordinates.
function arcSampler(outline: Outline) {
  const vertices = outline.path.slice(1).split(/\s+/).map((pair) => {
    const [x, y] = pair.split(',').map(Number)
    return { x, y }
  })
  const distances = [0]
  for (let i = 1; i < vertices.length; i++) {
    const a = vertices[i - 1], b = vertices[i]
    distances.push(distances[i - 1] + Math.hypot(b.x - a.x, b.y - a.y))
  }
  const length = distances[distances.length - 1]
  function pointAt(fraction: number): Point {
    const distance = (fraction % 1) * length
    const i = distances.findIndex((end) => end > distance)
    if (i < 1) return vertices[0]
    const t = (distance - distances[i - 1]) / (distances[i] - distances[i - 1])
    const a = vertices[i - 1], b = vertices[i]
    return { x: a.x + (b.x - a.x) * t, y: a.y + (b.y - a.y) * t }
  }

  // Keep the original vertices so a flag highlight follows every bend, even
  // when the affected zone crosses the seam of the bundled SVG.
  function trace(start: number, end: number) {
    const points = [pointAt(start)]
    for (let lap = Math.floor(start); lap <= Math.floor(end); lap++) {
      for (let i = 0; i < vertices.length - 1; i++) {
        const position = lap + distances[i] / length
        if (position > start && position < end) points.push(vertices[i])
      }
    }
    points.push(pointAt(end))
    return 'M' + points.map(({ x, y }) => `${x},${y}`).join(' ')
  }

  return { pointAt, trace, vertices }
}

// Fractions increase in racing order and may exceed one across the SVG seam.
function calibrated(sample: ReturnType<typeof arcSampler>, control: number,
  firstSplit: number, secondSplit: number, markers: Markers): CalibratedLapPath {
  const boundaries = [control, firstSplit, secondSplit, 1 + control]
  return {
    vertices: sample.vertices,
    corners: markers.corners.map(({ number, fraction }) => ({ number, point: sample.pointAt(control + fraction) })),
    flagZones: markers.flagZones.map(({ number, start, end }) => ({
      number, path: sample.trace(control + start, control + (end > start ? end : end + 1)),
    })),
    pointAtSector(sectorIndex, fraction) {
      if (!Number.isInteger(sectorIndex) || sectorIndex < 0 || sectorIndex > 2 ||
          !Number.isFinite(fraction) || fraction < 0 || fraction > 1) return null
      const start = boundaries[sectorIndex]
      return sample.pointAt(start + (boundaries[sectorIndex + 1] - start) * fraction)
    },
  }
}

const sampleCache = new Map<string, ReturnType<typeof arcSampler>>()
function sampleFor(outline: Outline) {
  const cached = sampleCache.get(outline.path)
  if (cached) return cached
  const result = arcSampler(outline)
  sampleCache.set(outline.path, result)
  return result
}

export function knownMapEdition(year: number | null | undefined,
  key: number | null | undefined, venue?: string | null) {
  if (key != null) return knownEditions.find((p) => p.year === year && p.circuit_key === key) ?? null
  const outline = circuitOutline(venue, year)
  if (!outline) return null
  return knownEditions.find((p) => p.year === year && circuitOutline(p.venue, year) === outline) ?? null
}

export function calibratedMapPackage(outline: Outline | null | undefined, year: number | null | undefined,
  bundle: MapPackage | null | undefined): CalibratedLapPath | null {
  if (!outline || !bundle || bundle.schema_version !== 1 || bundle.year !== year ||
      bundle.reference_only || bundle.outline_revision !== outlineRevision) return null
  const expected = circuitOutline(bundle.venue, year)
  if (!expected || expected.name !== outline.name || expected.path !== outline.path) return null
  const local = knownMapEdition(year, bundle.circuit_key)
  if (local && circuitOutline(local.venue, year) !== expected) return null
  const fraction = (n: number) => Number.isFinite(n) && n >= 0 && n < 1
  const [first, second] = bundle.sector_ends
  if (!fraction(bundle.control) || !fraction(first) || !fraction(second) || first <= 0 || second <= first ||
      bundle.corners.some((mark) => !fraction(mark.fraction)) ||
      bundle.flag_zones.some((zone) => !fraction(zone.start) || !fraction(zone.end) || zone.start === zone.end)) return null
  return calibrated(sampleFor(outline), bundle.control, bundle.control + first, bundle.control + second,
    { corners: bundle.corners, flagZones: bundle.flag_zones })
}
