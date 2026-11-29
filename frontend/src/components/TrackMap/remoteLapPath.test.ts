import { describe, expect, it } from 'vitest'
import type { CircuitLayout } from '../../types/generated/CircuitLayout'
import { buildRemoteLapPath } from './remoteLapPath'

function fixture(): CircuitLayout {
  return {
    circuit_key: 42, layout_year: 2026, source_year: 2026, has_lap_origin: true, rotation: 0,
    track: [[0, 0], [2, 0], [5, 0], [10, 0], [10, 5], [10, 10], [5, 10], [0, 10], [0, 5], [0, 0]],
    corners: [
      { number: 1, letter: '', x: 10, y: 0 },
      { number: 2, letter: 'A', x: 10, y: 10 },
      { number: 2, letter: 'B', x: 0, y: 10 },
    ],
    marshal_lights: [{ number: 1, letter: '', x: 5, y: 0 }, { number: 2, letter: '', x: 5, y: 10 }],
    marshal_sectors: [{ number: 1, letter: '', x: 10, y: 5 }, { number: 2, letter: '', x: 0, y: 5 }],
    mini_sector_indexes: [1, 4, 5, 9],
  }
}

describe('automatically loaded reference lap', () => {
  it('retains turn labels but does not use unversioned marshal boundaries for race control', () => {
    const result = buildRemoteLapPath(fixture(), 42, 2026)!
    expect(result.layoutYear).toBe(2026)
    expect(result.lap.corners.map((m) => String(m.number) + m.letter)).toEqual(['1', '2A', '2B'])
    expect(result.lap.flagZones).toEqual([])
  })

  it('uses mini-sector exit indexes and counts across all three timing sectors, including the lap end', () => {
    const result = buildRemoteLapPath(fixture(), 42, 2026)!
    expect(result.passageMethod([2, 1, 1])).toBe('indexed')
    expect(result.pointAtPassage(0, 0, [2, 1, 1])).toEqual({ x: 2, y: 10 })
    expect(result.pointAtPassage(1, 0, [2, 1, 1])).toEqual({ x: 10, y: 0 })
    expect(result.pointAtPassage(2, 0, [2, 1, 1])).toEqual({ x: 0, y: 10 })
    expect(result.pointAtPassage(2, 1, [2, 1, 1])).toBeNull()
  })

  it('leaves unlocated mini-sectors on the progress diagram when sector boundaries are unknown', () => {
    const data = fixture(), result = buildRemoteLapPath(data, 42, 2026)!
    expect(result.passageMethod([1, 1, 3])).toBeNull()
    expect(result.pointAtPassage(0, 0, [1, 1, 3])).toBeNull()
    expect(result.lap.pointAtSector(0, 0)).toBeNull()
    for (const counts of [[0, 3, 1], [1, 1], [1.5, 1, 2], [1, 1, 2, 0], undefined]) {
      expect(result.passageMethod(counts)).toBeNull()
    }
    for (const exits of [[1, 1, 5, 9], [1, 4, 5, 7], [1, 4, 50, 9], []]) {
      expect(buildRemoteLapPath({ ...data, mini_sector_indexes: exits }, 42, 2026)!.passageMethod([2, 1, 1])).toBeNull()
    }
    expect(buildRemoteLapPath({ ...data, has_lap_origin: false }, 42, 2026)!.passageMethod([2, 1, 1])).toBeNull()
  })

  it('keeps old archives as static reference and rejects wrong-venue, future or open laps', () => {
    const data = fixture()
    expect(buildRemoteLapPath({ ...data, layout_year: 2019 }, 42, 2026)!.lap.flagZones).toEqual([])
    const previous = buildRemoteLapPath({ ...data, source_year: 2025 }, 42, 2026)!
    expect(previous.lap.corners).toHaveLength(3)
    expect(previous.lap.flagZones).toEqual([])
    expect(previous.pointAtCoordinates(10, 0)).toBeNull()
    expect(previous.pointAtPassage(0, 0, [2, 1, 1])).toBeNull()
    expect(buildRemoteLapPath(data, 20, 2026)).toBeNull()
    expect(buildRemoteLapPath(data, 42, 2024)).toBeNull()
    expect(buildRemoteLapPath({ ...data, track: data.track.slice(0, -1) }, 42, 2026)).toBeNull()
  })

  it('places real positions in the same space as a rotated road and rejects distant coordinates', () => {
    const data = { ...fixture(), rotation: 90 }
    const map = buildRemoteLapPath(data, 42, 2026)!
    const measured = map.pointAtCoordinates(10, 10)!
    const turn = map.lap.corners[1].point
    expect(measured.x).toBeCloseTo(turn.x)
    expect(measured.y).toBeCloseTo(turn.y)
    // Keep the live XY sample's offset instead of snapping it to a historic lap.
    expect(map.pointAtCoordinates(10.1, 10)!.y).toBeCloseTo(measured.y - .1)
    expect(map.pointAtCoordinates(-1000, 1000)).toBeNull()
    expect(map.pointAtCoordinates(0, Number.NaN)).toBeNull()
  })

  it.each([2019, null])('keeps a current file with layout year %s on the reference diagram', (layout_year) => {
    const map = buildRemoteLapPath({ ...fixture(), layout_year }, 42, 2026)!
    expect(map.lap.corners).toHaveLength(3)
    expect(map.lap.flagZones).toEqual([])
    expect(map.passageMethod([2, 1, 1])).toBeNull()
    expect(map.pointAtPassage(0, 0, [2, 1, 1])).toBeNull()
    expect(map.pointAtCoordinates(10, 0)).toBeNull()
  })
})
