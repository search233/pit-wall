import { describe, expect, it } from 'vitest'
import type { DriverState } from '../../types/generated/DriverState'
import type { PitWallFrame } from '../../types/generated/PitWallFrame'
import { groupPassages, markerLabels, outlineTransform, passageLifetimeMs, recentPassage, schematicPoint, type PlotMarker } from './miniSectors'

function car(number: string, sector = 1, segment = 3): DriverState {
  return {
    number,
    status: 'racing',
    mini_sector_passage: { sector_index: sector, segment_index: segment, segments_per_sector: [5, 8, 6], timestamp_ms: 5000 },
  } as DriverState
}

function frame(drivers: DriverState[], time = 7000): PitWallFrame {
  return { timestamp_ms: time, state: { flag: 'green', drivers } } as PitWallFrame
}

describe('mini-sector position map', () => {
  it('places a marker at the exit of the reported mini-sector, groups matching cars and preserves focus choices', () => {
    const first = car('44'), second = car('4'), third = car('63', 2, 5)
    const groups = groupPassages(frame([first, second, third]))
    expect(groups).toHaveLength(2)
    expect(groups[0]).toMatchObject({ sector: 1, segment: 3, fraction: .5, drivers: [first, second] })
    expect(groups[1]).toMatchObject({ sector: 2, segment: 5, fraction: 1 })
  })

  it('uses the viewed media time to expire observations and omits future, pit and red-flag positions', () => {
    const driver = car('44')
    expect(recentPassage(driver, 5000 + passageLifetimeMs)).not.toBeNull()
    expect(recentPassage(driver, 5001 + passageLifetimeMs)).toBeNull()
    expect(recentPassage(driver, 4999)).toBeNull()
    for (const status of ['in_pit', 'pit_lane_start', 'retired', 'stopped'] as const) {
      expect(recentPassage({ ...driver, status }, 5000)).toBeNull()
    }
    const stopped = frame([driver])
    stopped.state.flag = 'red'
    expect(groupPassages(stopped)).toEqual([])
    expect(groupPassages(null)).toEqual([])
  })

  it('handles older recordings lacking passage data and rejects out-of-range indexes', () => {
    const oldDriver = { number: '44', status: 'racing' } as DriverState
    expect(groupPassages(frame([oldDriver, car('12', 3, 0), car('20', 2, 6), car('4', -1, -1)]))).toEqual([])
  })

  it('keeps sector schematic and physical outline projections separate and gives the focus label priority', () => {
    expect(schematicPoint(1, .5).y).toBeGreaterThan(schematicPoint(0, 1).y)
    expect(schematicPoint(2, 0).x).toBe(schematicPoint(0, 0).x)
    const transform = outlineTransform(1000, 500)
    expect(transform.x + 500 * transform.scale).toBeCloseTo(150)
    expect(transform.y + 250 * transform.scale).toBeCloseTo(102)
    const [group] = groupPassages(frame([car('44')]))
    const marker: PlotMarker = { group, point: { x: 150, y: 100 }, color: '#fff', label: 'HAM', focused: false }
    const focused = { ...marker, focused: true, label: 'NOR' }
    const placed = markerLabels([marker, focused])
    expect(placed.get(focused)?.x).toBeGreaterThan(150)
    expect(placed.get(marker)).not.toEqual(placed.get(focused))
  })
})
