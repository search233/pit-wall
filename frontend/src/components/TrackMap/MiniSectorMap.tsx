import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { useRaceStore } from '../../store/useRaceStore'
import type { CalibratedLapPath } from './lapPath'
import type { MapPackage } from '../../types/generated/MapPackage'
import type { PitWallFrame } from '../../types/generated/PitWallFrame'
import type { referenceOutline } from './outline'
import type { Point } from './geometry'
import type { RemoteMap } from './useCircuitLayout'
import type { MapCatalogInfo } from './useMapPackage'
import { positions } from './track'
import { mapAnnotations } from './mapAnnotations'
import { groupPassages, markerLabels, outlineTransform, plotHeight, plotWidth, reportedFlags, schematicPoint, type LabelBox, type PlotMarker } from './miniSectors'

function PassageMarkers({ markers, viewHeight, reserved }: { markers: PlotMarker[]; viewHeight: number; reserved?: LabelBox[] }) {
  const labels = markerLabels(markers, viewHeight, reserved)
  return [...markers].sort((a, b) => Number(a.focused) - Number(b.focused)).map((marker) => {
    const { group, point, color, focused } = marker
    const cars = group.drivers.map((d) => d.abbreviation ?? '#' + d.number).join('、')
    const label = labels.get(marker)
    return (
      <g key={`${group.sector}/${group.segment}/${group.count}`} className="passage-marker">
        <title>{`${cars} · 已通过 S${group.sector + 1} 第 ${group.segment + 1}/${group.count} 微段`}</title>
        {focused && <circle cx={point.x} cy={point.y} r={8.5} className="passage-focus" />}
        <circle cx={point.x} cy={point.y} r={group.drivers.length > 1 ? 6 : 4.5} fill={color} />
        {group.drivers.length > 1 && <text x={point.x} y={point.y} className="passage-count">{group.drivers.length}</text>}
        {label && <text x={label.x} y={label.y} className={focused ? 'passage-label focused' : 'passage-label'}>{marker.label}</text>}
      </g>
    )
  })
}

function SchematicLanes({ counts }: { counts?: readonly number[] }) {
  return [0, 1, 2].map((sector) => {
    const start = schematicPoint(sector, 0), end = schematicPoint(sector, 1)
    const count = counts?.[sector] ?? 0
    return (
      <g key={sector} className="passage-lane">
        <text x="5" y={start.y + 4}>S{sector + 1}</text>
        <line x1={start.x} x2={end.x} y1={start.y} y2={end.y} />
        {Array.from({ length: Math.min(64, count) }, (_, i) => {
          const p = schematicPoint(sector, (i + 1) / count)
          return <line key={i} className="passage-tick" x1={p.x} x2={p.x} y1={p.y - 4} y2={p.y + 4} />
        })}
      </g>
    )
  })
}

export type MapProps = {
  name: string | null
  year: number | null
  frame: PitWallFrame | null
  preview: boolean
  reference: ReturnType<typeof referenceOutline>
  localPath: CalibratedLapPath | null
  version: MapPackage | null
  catalog?: MapCatalogInfo | null
  remote: RemoteMap | null
  loading: boolean
}
type MeasuredView = { ghost(number: string, time: number): Point | null; tools: ReactNode }

export function MiniSectorMap({ name, year, frame, preview, localPath, version, remote, loading, reference, catalog, measured }: MapProps & { measured?: MeasuredView }) {
  const focus = useRaceStore((s) => s.focus)
  const disconnected = useRaceStore((s) => s.status?.mode === 'live' &&
    (s.connection !== 'connected' || s.status.connection_status !== 'connected'))
  const outline = remote?.outline ?? reference?.outline
  const path = remote?.lap ?? localPath
  const drawOutline = outline
  const groups = useMemo(() => groupPassages(frame), [frame])
  const stage = useRef<HTMLDivElement>(null)
  const [stageHeight, setStageHeight] = useState(plotHeight)
  useEffect(() => {
    if (!drawOutline || !stage.current) return
    const observer = new ResizeObserver(([entry]) => {
      const { width, height } = entry.contentRect
      if (width > 0 && height > 0) setStageHeight(Math.round(plotWidth * height / width))
    })
    observer.observe(stage.current)
    return () => observer.disconnect()
  }, [drawOutline])
  const viewHeight = drawOutline ? stageHeight : plotHeight
  const transform = useMemo(() => outline && outlineTransform(outline.width, outline.height, viewHeight), [outline, viewHeight])
  const annotations = useMemo(() => path && transform && mapAnnotations(path, transform, viewHeight), [path, transform, viewHeight])
  const flagText = reportedFlags(frame).map((flag) => ({
    ...flag, path: path?.flagZones.find((zone) => zone.number === flag.number)?.path,
  }))
  const markers: PlotMarker[] = [], schematic: PlotMarker[] = []
  const plot = (p: Point) => transform ? { x: transform.x + p.x * transform.scale, y: transform.y + p.y * transform.scale } : p
  const samples = measured && remote ? positions(frame, true) : null
  const measuredMarkers = frame?.state.drivers.flatMap((driver) => {
    const sample = samples?.get(driver.number)
    const p = sample && remote?.pointAtCoordinates(sample.x, sample.y)
    return p ? [{ number: driver.number, point: plot(p), label: driver.abbreviation ?? '#' + driver.number,
      color: driver.team_color ?? '#cfdae1', focused: driver.number === focus }] : []
  }) ?? []
  const measuredIds = new Set(measuredMarkers.map((m) => m.number))
  const measuredLabels = markerLabels(measuredMarkers, viewHeight, annotations?.boxes)
  const ghost = focus && measuredIds.has(focus) && frame && frame.state.flag !== 'red' && measured ? measured.ghost(focus, frame.timestamp_ms) : null
  const ghostAnchor = ghost && remote?.pointAtCoordinates(ghost.x, ghost.y)
  const ghostPoint = ghostAnchor && plot(ghostAnchor)
  for (const original of groups) {
    const group = measuredIds.size ? { ...original, drivers: original.drivers.filter((d) => !measuredIds.has(d.number)) } : original
    if (!group.drivers.length) continue
    const selected = group.drivers.find((d) => d.number === focus)
    const driver = selected ?? group.drivers[0]
    const counts = driver.mini_sector_passage?.segments_per_sector
    const onTrack = remote ? remote.pointAtPassage(group.sector, group.segment, counts)
      : path?.pointAtSector(group.sector, group.fraction)
    const list = drawOutline && !onTrack ? schematic : markers
    list.push({ group, point: onTrack ? plot(onTrack) : schematicPoint(group.sector, group.fraction),
      label: driver.abbreviation ?? '#' + driver.number, color: driver.team_color ?? '#cfdae1', focused: !!selected })
  }
  const selected = [...markers, ...schematic].find((m) => m.focused)
  const measuredFocus = measuredMarkers.find((m) => m.focused)
  const selectedDriver = frame?.state.drivers.find((d) => d.number === focus)
  const counts = groups[0]?.drivers[0].mini_sector_passage?.segments_per_sector
  const method = remote?.passageMethod(counts)
  const reading = measuredMarkers.length ? '实测车位' : '微分段估算'
  const estimate = remote ? (method === 'indexed' ? '按微段终点估位' : '按段序示意 →')
    : path ? '按大段内等距估位' : '按段序示意 →'
  const message = preview ? '等待本站实时计时'
    : disconnected ? '数据源已断开 · 显示最后收到的位置'
    : frame?.state.flag === 'red' ? '红旗暂停'
    : loading ? '正在加载本站地图'
    : measuredMarkers.length ? null
    : !groups.length ? '等待新的微分段通过记录' : null
  const priorLayout = remote && remote.layoutYear !== year
  const catalogName = catalog?.source === 'bundled' ? '内置地图' : catalog?.source === 'cache' ? '缓存地图'
    : catalog?.source === 'online' ? '在线地图' : '地图版本'
  const source = remote && (remote.layoutYear ? remote.layoutYear + (priorLayout ? ' 参考布局' : ' 布局') : '参考布局 · 年份未知')
  return (
    <section id="track-map" className={drawOutline ? "panel circuit estimated-map annotated-map" : "panel circuit estimated-map"} aria-labelledby="track-title">
      <header className="panel-head">
        <h2 id="track-title">{preview ? '赛前预览' : '赛道位置'}</h2>
        {name && <div className="passage-place">
          <span className="map-place" title={name}>{name}</span>
        </div>}
      </header>
      <div ref={stage} className="track-stage">
        <svg className="passage-plot" viewBox={`0 0 ${plotWidth} ${viewHeight}`} role="img"
          aria-label={`${name ?? ''} ${drawOutline ? '赛道轮廓' : '分段示意图'} · ${preview ? '赛前预览' : reading}`}>
          <desc>{markers.map(({ group }) =>
            `S${group.sector + 1} 第 ${group.segment + 1} 微段：${group.drivers.map((d) => d.abbreviation ?? d.number).join('、')}`).join('。')}</desc>
          {drawOutline && transform ? (
            <g transform={`translate(${transform.x} ${transform.y}) scale(${transform.scale})`}>
              <path className="passage-outline" d={drawOutline.path} vectorEffect="non-scaling-stroke" />
              {flagText.filter((zone) => zone.path).map((zone) => (
                <g key={zone.number} className="map-yellow-zone" data-zone={zone.number}>
                  <title>{zone.description}</title>
                  <path d={zone.path} vectorEffect="non-scaling-stroke" />
                  {zone.flag === 'double_yellow' && <path className="map-double-yellow" d={zone.path} vectorEffect="non-scaling-stroke" />}
                </g>
              ))}
            </g>
          ) : (
            !preview && <SchematicLanes counts={counts} />
          )}
          {annotations?.labels.map(({ label, title, point, tick, box }) => {
            const x = box.x + box.w / 2, y = box.y + box.h / 2
            return (
              <g key={label} className={tick ? 'map-split' : 'map-turn'}>
                <title>{title}</title>
                <line className="map-leader" x1={point.x} y1={point.y} x2={x} y2={y} />
                {tick && <line className="map-timing-line" x1={point.x - tick.x} y1={point.y - tick.y}
                  x2={point.x + tick.x} y2={point.y + tick.y} />}
                <rect x={box.x} y={box.y} width={box.w} height={box.h} rx="2" />
                <text x={x} y={y}>{label}</text>
              </g>
            )
          })}
          {ghostPoint && <g className="map-ghost-car"><circle cx={ghostPoint.x} cy={ghostPoint.y} r={8} /><title>预计出站</title></g>}
          {measuredMarkers.map((car) => {
            const label = measuredLabels.get(car)
            return <g className="passage-marker" key={car.number}>
              <title>{car.label} · 实测位置</title>
              {car.focused && <circle cx={car.point.x} cy={car.point.y} r={8.5} className="passage-focus" />}
              <circle cx={car.point.x} cy={car.point.y} r={4.5} fill={car.color} />
              {label && <text className="passage-label" x={label.x} y={label.y}>{car.label}</text>}
            </g>
          })}
          <PassageMarkers markers={markers} viewHeight={viewHeight} reserved={annotations?.boxes} />
        </svg>
      </div>
      {schematic.length > 0 && <svg className="map-sector-progress" viewBox={`0 0 ${plotWidth} ${plotHeight}`}
        role="img" aria-label="车手微分段进度示意">
        <SchematicLanes counts={counts} />
        <PassageMarkers markers={schematic} viewHeight={plotHeight} />
      </svg>}
      <footer className="passage-detail">
        {flagText.length > 0 && <p className="map-flag-summary" role="status">{flagText.map((zone) =>
          zone.description + (!zone.path ? '（位置未核实）' : priorLayout ? '（参考位置）' : '')).join(' · ')}</p>}
        {!preview && <strong>{reading}</strong>}
        {!preview && estimate && (!measuredMarkers.length || markers.length > 0) && <span>{estimate}</span>}
        {version && <span title={`生效时间 ${version.effective_from}${catalog?.publishedAt ? ' · 清单发布时间 ' + catalog.publishedAt : ''}`}>
          {catalogName} · {version.revision}{version.reference_only && ' · 参考轮廓'}
        </span>}
        {reference && !version && !localPath && !remote && <span>{reference.year} 参考轮廓</span>}
        {source && <span title={`TracingInsights · ${remote.sourceYear} 年赛事资料`}>{source}</span>}
        <p>{message ?? (selected
          ? `${selected.label} · 最近通过 S${selected.group.sector + 1} 第 ${selected.group.segment + 1}/${selected.group.count} 微段`
          : measuredFocus ? measuredFocus.label + ' · 实测位置'
          : selectedDriver ? `${selectedDriver.abbreviation ?? '#' + selectedDriver.number} · 暂无近期过段记录`
          : '标记随车手通过微分段更新')}</p>
      </footer>
      {measured?.tools}
    </section>
  )
}
