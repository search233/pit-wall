import { memo, useEffect, useRef, useState } from 'react'
import { useRaceStore } from '../../store/useRaceStore'
import {
  animationFraction,
  interpolate,
  projection,
  type Point,
} from './geometry'
import { TrackHistory } from './track'

function circle(ctx: CanvasRenderingContext2D, p: Point, radius: number) {
  ctx.beginPath()
  ctx.arc(p.x, p.y, radius, 0, Math.PI * 2)
}

function animate(canvas: HTMLCanvasElement, loss: HTMLInputElement) {
  const ctx = canvas.getContext('2d')
  const background = document.createElement('canvas')
  const base = background.getContext('2d')
  if (!ctx || !base) return
  let width = 0,
    height = 0,
    ratio = 0,
    resized = true,
    animation = 0
  let timeline = -1
  let history = new TrackHistory()
  let lastFrame: ReturnType<typeof useRaceStore.getState>['frame'] = null
  let project: ReturnType<typeof projection> | undefined

  function cacheTrack() {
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
    base.lineWidth = 8
    base.strokeStyle = '#414954'
    base.stroke()
    base.lineWidth = 3
    base.strokeStyle = '#20272e'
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
    if (width <= 0 || height <= 0) return
    const s = useRaceStore.getState()
    const frame = s.frame
    const redraw = resized || ratio !== window.devicePixelRatio
    if (redraw) {
      ratio = window.devicePixelRatio || 1
      canvas.width = background.width = Math.round(width * ratio)
      canvas.height = background.height = Math.round(height * ratio)
      resized = false
    }
    const changed = frame !== lastFrame || timeline !== s.timeline
    if (changed) {
      if (!frame || timeline !== s.timeline) history = new TrackHistory()
      if (frame) history.update(frame, s.previousFrame)
      lastFrame = frame
      timeline = s.timeline
    }
    if (changed || redraw) cacheTrack()
    ctx.setTransform(1, 0, 0, 1, 0, 0)
    ctx.clearRect(0, 0, canvas.width, canvas.height)
    ctx.drawImage(background, 0, 0)
    ctx.setTransform(ratio, 0, 0, ratio, 0, 0)
    if (!frame || !project || !history.cars.size) {
      ctx.fillStyle = '#acb4bc'
      ctx.font = '13px system-ui'
      ctx.textAlign = 'center'
      ctx.fillText('等待赛车坐标', width / 2, height / 2)
      return
    }
    ctx.font = 'bold 11px monospace'
    ctx.textAlign = 'left'
    const fraction = animationFraction(now, s.receivedAt, s.previousReceivedAt)
    for (const d of frame.state.drivers) {
      const car = history.cars.get(d.number)
      if (!car) continue
      const p = project(
        interpolate(history.previous.get(d.number), car, fraction),
      )
      if (d.number === s.focus) {
        circle(ctx, p, 8)
        ctx.strokeStyle = '#e5ff8a'
        ctx.lineWidth = 2
        ctx.stroke()
      }
      circle(ctx, p, 4.5)
      ctx.fillStyle = d.team_color ?? '#ddd'
      ctx.fill()
      ctx.lineWidth = 3
      ctx.strokeStyle = '#14171b'
      const label = d.abbreviation ?? d.number
      ctx.strokeText(label, p.x + 9, p.y + 3)
      ctx.fillStyle = '#f4f5f7'
      ctx.fillText(label, p.x + 9, p.y + 3)
    }
    const seconds = loss.valueAsNumber
    if (
      s.focus &&
      history.cars.has(s.focus) &&
      frame.state.flag !== 'red' &&
      loss.validity.valid &&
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
        ctx.strokeStyle = '#e5ff8a'
        ctx.lineWidth = 2
        ctx.stroke()
        ctx.setLineDash([])
        ctx.fillStyle = '#e5ff8a'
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

export const TrackMap = memo(function TrackMap() {
  const canvas = useRef<HTMLCanvasElement>(null)
  const loss = useRef<HTMLInputElement>(null)
  const [seconds, setSeconds] = useState('21.0')
  useEffect(() => {
    if (canvas.current && loss.current)
      return animate(canvas.current, loss.current)
  }, [])
  return (
    <section className="panel circuit">
      <header className="panel-head">
        <div>
          <small>TRACK POSITION</small>
          <h2>实时赛道图</h2>
        </div>
        <label className="pit-loss">
          进站耗时 (s)
          <input
            ref={loss}
            type="number"
            min="0"
            max="60"
            step="0.1"
            value={seconds}
            onChange={(e) => setSeconds(e.target.value)}
          />
        </label>
      </header>
      <canvas
        ref={canvas}
        className="track-canvas"
        role="img"
        aria-label="实时赛车位置、焦点车手和进站幽灵车"
      />
      <footer className="map-key">
        轨迹按实测坐标绘制，横线为圈数变化时估算的发车线。虚线圈按焦点车手近期轨迹估算出站位置。
      </footer>
    </section>
  )
})
