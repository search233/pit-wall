import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it } from 'vitest'
import type { DriverState } from '../../types/generated/DriverState'
import type { MapEvent } from '../../types/generated/MapEvent'
import type { PitWallFrame } from '../../types/generated/PitWallFrame'
import { MiniSectorMap, type MapProps } from './MiniSectorMap'
import { calibratedMapPackage } from './lapPath'
import { exampleMapPackage } from './mapFixtures'
import { mapContext } from './mapContext'
import { outlineTransform } from './miniSectors'
import { referenceOutline } from './outline'

const shanghai: MapEvent = {
  year: 2026, round: 2, venue: 'Shanghai', meeting: 'Chinese Grand Prix',
  circuit_key: 49, circuit_id: 'shanghai', layout_id: 'shanghai-1',
  fp1_utc: '2026-03-13T03:30:00Z', race_utc: '2026-03-15T07:00:00Z',
}
const friday = Date.parse(shanghai.fp1_utc)

function timedFrame(venue: string, key: number): PitWallFrame {
  const driver = {
    number: '44', abbreviation: 'HAM', status: 'racing',
    mini_sector_passage: { sector_index: 0, segment_index: 4, segments_per_sector: [5, 8, 7], timestamp_ms: 1000 },
  } as DriverState
  return {
    timestamp: shanghai.fp1_utc, timestamp_ms: 1000, sequence: 1, pit_predictions: {},
    state: {
      session_year: 2026, session_name: 'Practice 1', circuit_key: key, circuit_short_name: venue,
      meeting_name: 'Example Grand Prix', drivers: [driver], messages: [], flag: 'green', sector_flags: {},
      session_clock: null, current_lap: null, total_laps: null, weather: null,
    },
  }
}

it('selects Shanghai before FP1 and waits for a fresh matching or live session', () => {
  expect(mapContext(null, 'live', shanghai, friday)).toMatchObject({ name: 'Shanghai', preview: true, frame: null })
  const old = timedFrame('Melbourne', 10)
  // Snapshot arrived today, but the session described by the feed is last weekend's.
  old.state.session_start_utc = '2026-03-08T04:00:00Z'
  expect(mapContext(old, 'live', shanghai, friday)).toMatchObject({ name: 'Shanghai', preview: true, frame: null })
  expect(mapContext(old, 'live', null, friday)).toMatchObject({ preview: true, frame: null })
  expect(mapContext(old, 'replay', shanghai, friday)).toMatchObject({ name: 'Melbourne', preview: false, frame: old })
  expect(mapContext(timedFrame('Shanghai', 49), 'live', shanghai, friday).preview).toBe(false)
  expect(mapContext(timedFrame('Melbourne', 10), 'live', shanghai, friday).name).toBe('Melbourne')
  expect(mapContext(null, 'replay', shanghai, friday)).toMatchObject({ name: null, preview: false })
})

describe.each([['Shanghai', 49], ['Lusail', 150], ['São Paulo', 14]] as const)('%s weekend map', (venue, key) => {
  function subject(): MapProps {
    const year = 2026
    const version = exampleMapPackage(venue, key)
    const reference = referenceOutline(venue, year)!
    const localPath = calibratedMapPackage(reference.outline, year, version)!
    return { name: venue, year, reference, localPath, version, frame: null, preview: true, remote: null, loading: false }
  }
  const draw = (props: MapProps) => renderToStaticMarkup(<MiniSectorMap {...props} />)

  it('shows the public reference outline before timing or a verified map is available', () => {
    const html = draw({ ...subject(), version: null, localPath: null })
    expect(html).toContain('赛前预览')
    expect(html).toContain('class="passage-outline"')
    expect(html).not.toContain('class="map-turn"')
    expect(html).not.toContain('class="passage-marker"')
    expect(html).not.toContain('class="map-yellow-zone"')
  })

  it('opens with the annotated outline before the first frame and no live markers', () => {
    const props = subject()
    props.catalog = { source: 'bundled', publishedAt: '2026-03-12T09:00:00Z' }
    const html = draw(props)
    expect(html).toContain('内置地图 · ' + props.version!.revision)
    expect(html).toContain('清单发布时间 2026-03-12T09:00:00Z')
    expect(html).toContain('赛前预览')
    expect(html).toContain('class="passage-outline"')
    expect(html).toContain('class="map-turn"')
    expect(html.match(/class="map-timing-line"/g)).toHaveLength(3)
    expect(html).not.toContain('class="passage-marker"')
    expect(html).not.toContain('class="map-yellow-zone"')
  })

  it('places the final S1 mini-sector on I1 and expires the driver marker', () => {
    const props = subject()
    const frame = timedFrame(venue, props.version!.circuit_key)
    props.frame = frame
    props.preview = false
    const html = draw(props)
    const mark = props.localPath!.pointAtSector(1, 0)!
    const dimensions = props.reference!.outline
    const scale = outlineTransform(dimensions.width, dimensions.height)
    expect(html).toContain('按大段内等距估位')
    const car = html.match(/class="passage-marker".*?<circle cx="([^"]+)" cy="([^"]+)"/)
    expect(Number(car?.[1])).toBeCloseTo(scale.x + mark.x * scale.scale)
    expect(Number(car?.[2])).toBeCloseTo(scale.y + mark.y * scale.scale)
    frame.timestamp_ms += 20_001
    expect(draw(props)).not.toContain('class="passage-marker"')
  })

  it('paints the reported arcs, clears them independently, and labels unmapped zones in text', () => {
    const props = subject()
    const frame = timedFrame(venue, props.version!.circuit_key)
    props.frame = frame
    props.preview = false
    const zones = props.localPath!.flagZones
    const first = zones.find((zone) => zone.number === 5)!
    const second = zones.find((zone) => zone.number === 6)!
    frame.state.sector_flags = { [first.number]: 'yellow' }
    const single = draw(props)
    expect(single.match(/data-zone="\d+"/g)).toEqual([`data-zone="${first.number}"`])
    expect(single).toContain(`d="${first.path}"`)
    frame.state.sector_flags[second.number] = 'double_yellow'
    expect(draw(props).match(/class="map-yellow-zone"/g)).toHaveLength(2)
    delete frame.state.sector_flags[first.number]
    const cleared = draw(props)
    expect(cleared.match(/data-zone="\d+"/g)).toEqual([`data-zone="${second.number}"`])
    expect(cleared).toContain('class="map-double-yellow"')
    const unknown = 99
    frame.state.sector_flags = { [unknown]: 'yellow' }
    expect(draw(props)).toContain(`${unknown} 区黄旗（位置未核实）`)
    expect(draw(props)).not.toContain('class="map-yellow-zone"')
  })
})
