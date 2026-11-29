import { describe, expect, it } from 'vitest'
import { calibratedMapPackage, knownMapEdition } from './lapPath'
import { exampleMapPackage } from './mapFixtures'
import { mapAnnotations } from './mapAnnotations'
import { outlineTransform, plotWidth } from './miniSectors'
import { circuitOutline } from './outline'

const editions = [
  { key: 49, venue: 'Shanghai', alias: 'Shanghai International Circuit' },
  { key: 150, venue: 'Lusail', alias: 'Losail' },
  { key: 14, venue: 'São Paulo', alias: 'Interlagos' },
]

describe.each(editions)('versioned maps for $venue', ({ key, venue, alias }) => {
  const bundle = exampleMapPackage(venue, key)
  const outline = circuitOutline(venue, bundle.year)!
  const map = calibratedMapPackage(outline, bundle.year, bundle)!

  it('resolves the matching event and rejects a different outline or year', () => {
    expect(knownMapEdition(bundle.year, key)).toEqual(knownMapEdition(bundle.year, null, alias))
    expect(knownMapEdition(bundle.year, 99999, venue)).toBeNull()
    expect(calibratedMapPackage(outline, 2025, bundle)).toBeNull()
    expect(calibratedMapPackage(outline, bundle.year, { ...bundle, outline_revision: 'other' })).toBeNull()
    expect(calibratedMapPackage(outline, bundle.year, { ...bundle, reference_only: true })).toBeNull()
    expect(calibratedMapPackage(outline, bundle.year, { ...bundle, venue: 'Suzuka' })).toBeNull()
    expect(calibratedMapPackage(outline, bundle.year, { ...bundle, circuit_key: key === 14 ? 49 : 14 })).toBeNull()
  })

  it('joins the three sectors at the two intermediates and the control line', () => {
    expect(map.pointAtSector(0, 1)).toEqual(map.pointAtSector(1, 0))
    expect(map.pointAtSector(1, 1)).toEqual(map.pointAtSector(2, 0))
    const start = map.pointAtSector(0, 0)!
    const finish = map.pointAtSector(2, 1)!
    expect(finish.x).toBeCloseTo(start.x)
    expect(finish.y).toBeCloseTo(start.y)
    expect(map.pointAtSector(1, 0.5)).not.toEqual(map.pointAtSector(1, 1))
    for (const [sector, f] of [[3, 0], [-1, 0], [0.5, 0], [0, 1.1], [1, -0.1], [0, NaN]]) {
      expect(map.pointAtSector(sector, f)).toBeNull()
    }
  })

  it('draws all zone arcs including the arc across the control line', () => {
    const points = map.flagZones.map(({ path }) => path.slice(1).split(' ').map((pair) => {
      const [x, y] = pair.split(',').map(Number)
      return { x, y }
    }))
    const length = (pts: readonly { x: number; y: number }[]) =>
      pts.slice(1).reduce((sum, p, i) => sum + Math.hypot(p.x - pts[i].x, p.y - pts[i].y), 0)
    points.forEach((zone, i) => {
      const end = zone[zone.length - 1], next = points[(i + 1) % points.length][0]
      expect(Math.hypot(end.x - next.x, end.y - next.y)).toBeLessThan(1e-6)
    })
    expect(points.reduce((total, pts) => total + length(pts), 0)).toBeCloseTo(length(map.vertices), 6)
  })

  it('omits a withdrawn zone without extending either neighbouring zone', () => {
    const revised = calibratedMapPackage(outline, bundle.year, {
      ...bundle, flag_zones: bundle.flag_zones.filter((z) => z.number !== 6),
    })!
    expect(revised.flagZones).toEqual(map.flagZones.filter((z) => z.number !== 6))
  })

  it('places synthetic turn and split labels inside the diagram without overlap', () => {
    for (const height of [180, 204, 320, 450]) {
      const transform = outlineTransform(outline.width, outline.height, height)
      const { labels, boxes } = mapAnnotations(map, transform, height)
      expect(labels.map(({ label }) => label)).toEqual(['S3/S1', 'S1/S2', 'S2/S3', 'T1', 'T2', 'T3'])
      for (const [i, b] of boxes.entries()) {
        expect(b.x >= 0 && b.x + b.w <= plotWidth && b.y >= 0 && b.y + b.h <= height).toBe(true)
        expect(boxes.slice(i + 1).some((p) => b.x < p.x + p.w && b.x + b.w > p.x &&
          b.y < p.y + p.h && b.y + b.h > p.y)).toBe(false)
      }
    }
  })
})
