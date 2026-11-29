import { memo, useEffect, useMemo, useRef, useState, type RefObject } from 'react'
import { useRaceStore } from '../../store/useRaceStore'
import type { PitWallFrame } from '../../types/generated/PitWallFrame'
import {
  animationFraction,
  interpolate,
  projection,
  type Point,
} from './geometry'
import { TrackHistory, positions, type MapCoverage } from './track'
import { MiniSectorMap, type MapProps } from './MiniSectorMap'
import { useCircuitLayout } from './useCircuitLayout'
import { recentPassage, reportedFlags } from './miniSectors'
import { knownMapEdition, calibratedMapPackage } from './lapPath'
import { mapContext } from './mapContext'
import { useMapPackage, useUpcomingEvent } from './useMapPackage'
import { referenceOutline } from './outline'

function circle(ctx: CanvasRenderingContext2D, p: Point, radius: number) {
  ctx.beginPath()
  ctx.arc(p.x, p.y, radius, 0, Math.PI * 2)
}

type CarLabel = { point: Point; text: string; focused: boolean }

function drawLabels(
  ctx: CanvasRenderingContext2D,
  labels: CarLabel[],
  width: number,
) {
  const occupied: { left: number; right: number; y: number }[] = []
  ctx.font = 'bold 11px monospace'
  ctx.textAlign = 'left'
  for (const { point, text, focused } of labels) {
    if (focused) {
      circle(ctx, point, 8)
      ctx.strokeStyle = '#78d9ff'
      ctx.lineWidth = 2
      ctx.stroke()
    }

    const size = ctx.measureText(text).width
    const left = [point.x + 9, point.x - 9 - size].find(
      (x) =>
        x >= 2 && x + size <= width - 2 &&
        !occupied.some((box) =>
          Math.abs(box.y - point.y) < 13 && x < box.right + 3 && x + size > box.left - 3
        ),
    )
    if (left === undefined) continue
    occupied.push({ left, right: left + size, y: point.y })
    ctx.lineWidth = 3
    ctx.strokeStyle = '#0c131a'
    ctx.strokeText(text, left, point.y + 3)
    ctx.fillStyle = focused ? '#a2e4ff' : '#edf2f7'
    ctx.fillText(text, left, point.y + 3)
  }
}

type TrackModel = { history: TrackHistory; frame: PitWallFrame | null; timeline: number }

function animate(
  canvas: HTMLCanvasElement,
  lossInput: RefObject<HTMLInputElement | null>,
  model: RefObject<TrackModel | null>,
) {
  const ctx = canvas.getContext('2d')
  const background = document.createElement('canvas')
  const base = background.getContext('2d')
  if (!ctx || !base) return
  let width = 0,
    height = 0,
    ratio = 0,
    resized = true,
    animation = 0
  let lastDrawn: TrackModel | null = null
  let project: ReturnType<typeof projection> | undefined

  function cacheTrack(history: TrackHistory) {
    if (!base) return
    base.setTransform(ratio, 0, 0, ratio, 0, 0)
    base.clearRect(0, 0, width, height)
    const box = history.bounds()
    project = box ? projection(box, width, height, 36) : undefined
    if (!project) return
    base.beginPath()
    for (const point of history.trail.values()) {
      const p = project(point)
      if (point.connected) base.lineTo(p.x, p.y)
      else {
        base.moveTo(p.x, p.y)
        base.fillStyle = '#66717e'
        base.fillRect(p.x - 1, p.y - 1, 2, 2)
      }
    }
    base.lineJoin = base.lineCap = 'round'
    base.lineWidth = 7
    base.strokeStyle = '#597184'
    base.stroke()
    base.lineWidth = 3
    base.strokeStyle = '#223447'
    base.stroke()
    if (history.finish) {
      const [a, b] = history.finish.map(project)
      const length = Math.hypot(b.x - a.x, b.y - a.y) || 1
      const dx = (7 * (b.y - a.y)) / length,
        dy = (7 * (a.x - b.x)) / length
      base.beginPath()
      base.moveTo(b.x - dx, b.y - dy)
      base.lineTo(b.x + dx, b.y + dy)
      base.strokeStyle = '#e5e8ec'
      base.lineWidth = 3
      base.stroke()
    }
  }

  const observer = new ResizeObserver(([entry]) => {
    width = entry.contentRect.width
    height = entry.contentRect.height
    resized = true
  })
  observer.observe(canvas)
  function draw(now: number) {
    if (!ctx) return
    animation = requestAnimationFrame(draw)
    const current = model.current
    if (!current || width <= 0 || height <= 0) return
    const { history, frame } = current
    const s = useRaceStore.getState()
    const redraw = resized || ratio !== window.devicePixelRatio
    if (redraw) {
      ratio = window.devicePixelRatio || 1
      canvas.width = background.width = Math.round(width * ratio)
      canvas.height = background.height = Math.round(height * ratio)
      resized = false
    }
    if (current !== lastDrawn || redraw) {
      cacheTrack(history)
      lastDrawn = current
    }
    ctx.setTransform(1, 0, 0, 1, 0, 0)
    ctx.clearRect(0, 0, canvas.width, canvas.height)
    ctx.drawImage(background, 0, 0)
    ctx.setTransform(ratio, 0, 0, ratio, 0, 0)
    if (!frame || !project || !history.cars.size) return
    const labels: CarLabel[] = []
    const fraction = animationFraction(now, s.receivedAt, s.previousReceivedAt)
    for (const d of frame.state.drivers) {
      const car = history.cars.get(d.number)
      if (!car) continue
      const p = project(
        interpolate(history.previous.get(d.number), car, fraction),
      )
      circle(ctx, p, 4.5)
      ctx.fillStyle = d.team_color ?? '#ddd'
      ctx.fill()
      const label = { point: p, text: d.abbreviation ?? d.number, focused: d.number === s.focus }
      if (label.focused) labels.unshift(label)
      else labels.push(label)
    }
    drawLabels(ctx, labels, width)
    const loss = lossInput.current
    const seconds = loss?.valueAsNumber ?? NaN
    if (
      s.focus &&
      history.cars.has(s.focus) &&
      frame.state.flag !== 'red' &&
      loss?.validity.valid &&
      Number.isFinite(seconds)
    ) {
      const displayTime = s.previousFrame
        ? s.previousFrame.timestamp_ms +
          fraction * (frame.timestamp_ms - s.previousFrame.timestamp_ms)
        : frame.timestamp_ms
      const ghost = history.ghost(s.focus, displayTime - seconds * 1000)
      if (ghost) {
        const p = project(ghost)
        circle(ctx, p, 9)
        ctx.setLineDash([3, 3])
        ctx.strokeStyle = '#78d9ff'
        ctx.lineWidth = 2
        ctx.stroke()
        ctx.setLineDash([])
        ctx.fillStyle = '#78d9ff'
        ctx.fillText('PIT', p.x + 11, p.y - 6)
      }
    }
  }
  animation = requestAnimationFrame(draw)
  return () => {
    observer.disconnect()
    cancelAnimationFrame(animation)
  }
}

function PositionMap({ live, ...mapProps }: MapProps & { live: boolean }) {
  const { name, remote } = mapProps
  const canvas = useRef<HTMLCanvasElement>(null)
  const loss = useRef<HTMLInputElement>(null)
  const model = useRef<TrackModel | null>(null)
  const [coverage, setCoverage] = useState<MapCoverage>('empty')
  const [focusLabel, setFocusLabel] = useState<string | null>(null)
  const [seconds, setSeconds] = useState('21.0')
  const disconnected = useRaceStore((s) => s.connection !== 'connected' || s.status?.connection_status !== 'connected')
  const hasRecentPassage = useRaceStore(({ frame }) => coverage === 'trail' && !!frame
    && frame.state.flag !== 'red'
    && frame.state.drivers.some((d) => recentPassage(d, frame.timestamp_ms) !== null))
  const hasTrack = coverage !== 'empty' && !hasRecentPassage && !(remote && coverage === 'trail')
  const onReference = useRaceStore(({ frame }) => {
    if (!remote || !hasTrack) return false
    for (const sample of positions(frame, true).values()) {
      if (remote.pointAtCoordinates(sample.x, sample.y)) return true
    }
    return false
  })

  useEffect(() => {
    // Track frames even before the first coordinate arrives and while the tab is hidden.
    function capture() {
      const { frame, previousFrame, timeline, focus } = useRaceStore.getState()
      const previous = model.current
      if (!previous || previous.frame !== frame || previous.timeline !== timeline) {
        const history = frame && previous?.timeline === timeline ? previous.history : new TrackHistory()
        if (frame) history.update(frame, previousFrame)
        model.current = { history, frame, timeline }
        setCoverage(history.coverage())
      }
      const driver = focus && model.current?.history.cars.has(focus)
        ? frame?.state.drivers.find((d) => d.number === focus)
        : null
      setFocusLabel(driver ? driver.abbreviation ?? '#' + driver.number : null)
    }
    const unsubscribe = useRaceStore.subscribe(capture)
    capture()
    return unsubscribe
  }, [])

  useEffect(() => {
    if (hasTrack && !onReference && canvas.current) return animate(canvas.current, loss, model)
  }, [hasTrack, onReference])

  const hasCars = coverage === 'positions' || coverage === 'locating'
  const tools = hasCars && focusLabel && (
    <footer className="map-tools">
      <div className="map-key" aria-label="赛道图图例">
        <span className="map-focus-label" title={`焦点车手 · ${focusLabel}`}>
          <i className="map-focus" aria-hidden="true" />
          <span className="sr-only">焦点车手 </span>{focusLabel}
        </span>
        <span><i className="map-ghost" aria-hidden="true" />预测出站</span>
        {!onReference && <span><i className="map-finish" aria-hidden="true" />估算起终线</span>}
      </div>
      <details className="map-settings">
        <summary aria-label="赛道图设置">设置</summary>
        <label className="pit-loss">
          <span>进站耗时</span>
          <span className="pit-loss-value">
            <input
              ref={loss}
              aria-label="进站耗时（秒）"
              type="number"
              min="0"
              max="60"
              step="0.1"
              value={seconds}
              onChange={(e) => setSeconds(e.target.value)}
            />
            <span aria-hidden="true">s</span>
          </span>
        </label>
      </details>
    </footer>
  )
  if (!hasTrack || onReference) {
    const measured = onReference ? { tools, ghost: (number: string, time: number) => {
      const input = loss.current
      if (!input?.validity.valid || !Number.isFinite(input.valueAsNumber)) return null
      return model.current?.history.ghost(number, time - input.valueAsNumber * 1000) ?? null
    } } : undefined
    return <MiniSectorMap {...mapProps} measured={measured} />
  }
  const flags = reportedFlags(mapProps.frame)
  const message = live && disconnected ? '实时源已断开 · 显示上次收到的位置和轨迹'
    : coverage === 'locating' ? '已定位，正在累积赛道轨迹'
    : coverage === 'trail' ? '已记录轨迹 · 等待新的赛车坐标' : null
  return (
    <section id="track-map" className="panel circuit" aria-labelledby="track-title">
      <header className="panel-head">
        <h2 id="track-title">{live ? '实时赛道图' : '回放赛道图'}</h2>
        {name && <span className="map-place" title={name}>{name}</span>}
      </header>
      <div className="track-stage">
        <canvas ref={canvas} className="track-canvas" role="img" aria-label="实测赛车位置与行驶轨迹" />
        {message && <p className="map-caption" role="status">{message}</p>}
      </div>
      {flags.length > 0 && <p className="map-flag-summary" role="status">
        {flags.map((flag) => flag.description + '（位置未核实）').join(' · ')}
      </p>}
      {tools}
    </section>
  )
}

export const TrackMap = memo(function TrackMap() {
  const frame = useRaceStore((s) => s.frame)
  const idle = useRaceStore((s) => s.status?.mode === 'replay' && !s.status.file && s.status.phase === 'empty')
  const mode = useRaceStore((s) => s.status?.mode)
  const mapMode = idle ? undefined : mode
  const subscribed = useRaceStore((s) => s.status?.subscribed_channels?.includes('Position.z') === true)
  const upcoming = useUpcomingEvent(mapMode !== 'replay')
  const { name: sessionName, year, circuitKey, meeting, preview, frame: mapFrame } = mapContext(idle ? null : frame, mapMode, upcoming, Date.now())
  const frameUtc = mapFrame ? mapFrame.source_utc ??
    (mode === 'live' ? mapFrame.timestamp : mapFrame.state.session_start_utc ?? null) : null
  const unknownTime = !!mapFrame && frameUtc === null
  const edition = knownMapEdition(year, circuitKey, sessionName)
  const mapKey = circuitKey ?? edition?.circuit_key ?? null
  const { version, allowArchive, catalog } = useMapPackage(year, unknownTime ? null : mapKey, frameUtc)
  // The server also has an offline catalog and may already have revoked a bundled zone.
  // Until it answers for this instant, draw only the reference outline.
  const name = version?.venue ?? edition?.venue ?? sessionName
  const reference = useMemo(() => referenceOutline(name, year), [name, year])
  const outline = reference?.outline ?? null
  const localPath = useMemo(() => calibratedMapPackage(outline, year, version), [outline, year, version])
  const archiveKey = allowArchive && !preview ? mapKey : null
  const { map: remote, loading } = useCircuitLayout(year, archiveKey, meeting)
  const props = { name, year, frame: mapFrame, preview, localPath, version, remote, loading, reference, catalog }
  if (preview || version) return <MiniSectorMap {...props} />
  if (mode === 'replay' || (mode === 'live' && subscribed)) {
    return <PositionMap key={`${mode}/${year}/${circuitKey ?? name}`} {...props} live={mode === 'live'} />
  }
  return <MiniSectorMap {...props} />
})
