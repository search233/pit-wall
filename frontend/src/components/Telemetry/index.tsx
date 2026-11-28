import { memo, useEffect, useId, useRef } from 'react'
import uPlot from 'uplot'
import 'uplot/dist/uPlot.min.css'
import { useRaceStore } from '../../store/useRaceStore'
import { channels, TelemetryHistory } from './history'

const titles = ['车速 · km/h', '油门 / 刹车 · %', '挡位', 'DRS · 原始状态码']
const colors = ['#cafa50', '#76c7ff']
const unavailable =
  '当前数据源未包含高频遥测（需 F1 TV Token 或切换至历史回放模式）'

function options(index: number, width: number, sync: string): uPlot.Options {
  const series: uPlot.Series[] = [{}]
  for (const [driver, color] of colors.entries()) {
    for (const channel of channels[index]) {
      series.push({
        label: (driver ? 'B ' : 'A ') + channel,
        stroke: color,
        width: 1.7,
        dash: channel === 'brake_pct' ? [4, 3] : undefined,
        paths: index >= 2 ? uPlot.paths.stepped?.({ align: 1 }) : undefined,
        points: { size: 3 },
      })
    }
  }
  const axis: uPlot.Axis = {
    stroke: '#9ea8b2',
    font: '10px monospace',
    grid: { stroke: '#32363b', width: 1 },
    ticks: { show: false },
  }
  return {
    width,
    height: 100,
    series,
    legend: { show: false },
    cursor: {
      sync: { key: sync, scales: ['x', null] },
      drag: { x: false, y: false },
    },
    scales: {
      x: { time: false },
      y: {
        range:
          index === 0
            ? [0, 420]
            : index === 1
              ? [0, 100]
              : index === 2
                ? [0, 8]
                : (_u, min, max) => [
                    Math.min(0, min ?? 0),
                    Math.max(14, max ?? 14),
                  ],
      },
    },
    axes: [
      {
        ...axis,
        size: 22,
        space: 45,
        values: (u, ticks) =>
          ticks.map((t) => Math.round(t - (u.scales.x.max ?? 0)) + 's'),
      },
      { ...axis, size: 36, space: 25 },
    ],
    padding: [8, 16, 0, 0],
  }
}

const Charts = memo(function Charts() {
  const container = useRef<HTMLDivElement>(null)
  const empty = useRef<HTMLParagraphElement>(null)
  const sync = useId()
  useEffect(() => {
    if (!container.current || !empty.current) return
    const host = container.current,
      message = empty.current
    const history = new TelemetryHistory()
    const slots = Array.from(
      host.querySelectorAll<HTMLDivElement>('.plot-slot'),
    )
    let plots: uPlot[] = []
    let timeline = -1
    let previous: ReturnType<typeof useRaceStore.getState>['frame'] = null
    let a: string | null = null,
      b: string | null = null

    function update() {
      const state = useRaceStore.getState()
      const frame = state.frame
      if (
        timeline === state.timeline &&
        previous === frame &&
        a === state.focus &&
        b === state.comparison
      )
        return
      if (!frame || state.timeline !== timeline) history.clear()
      if (frame && frame !== previous)
        history.push(frame.timestamp_ms, frame.state.drivers)
      previous = frame
      timeline = state.timeline
      a = state.focus
      b = state.comparison
      const { plots: data, available, end } = history.select(a, b)
      message.hidden = available
      host.hidden = !available
      if (!available) {
        for (const chart of plots) chart.destroy()
        plots = []
        return
      }
      if (!plots.length) {
        plots = slots.map(
          (slot, index) =>
            new uPlot(
              options(index, Math.max(1, slot.clientWidth), sync),
              data[index],
              slot,
            ),
        )
      }
      plots.forEach((chart, i) =>
        chart.batch(() => {
          chart.setData(data[i], false)
          chart.setScale('x', { min: end - 60, max: end })
        }),
      )
    }
    const observer = new ResizeObserver(() => {
      plots.forEach((chart, i) => {
        const width = slots[i].clientWidth
        if (width > 0 && width !== chart.width)
          chart.setSize({ width, height: 100 })
      })
    })
    observer.observe(host)
    const unsubscribe = useRaceStore.subscribe(update)
    update()
    return () => {
      unsubscribe()
      observer.disconnect()
      plots.forEach((chart) => chart.destroy())
    }
  }, [sync])
  return (
    <>
      <p ref={empty} className="wave-empty">
        {unavailable}
      </p>
      <div ref={container} hidden className="plot-grid">
        {titles.map((title) => (
          <figure key={title}>
            <figcaption>{title}</figcaption>
            <div className="plot-slot" />
          </figure>
        ))}
      </div>
    </>
  )
})

export const TelemetryPanel = memo(function TelemetryPanel() {
  const drivers = useRaceStore((s) => s.frame?.state.drivers)
  const focus = useRaceStore((s) => s.focus)
  const other = useRaceStore((s) => s.comparison)
  const select = useRaceStore((s) => s.selectFocus)
  const compare = useRaceStore((s) => s.compare)
  return (
    <section className="panel waves">
      <header className="panel-head">
        <div>
          <small>HEAD TO HEAD</small>
          <h2>双车遥测</h2>
        </div>
        <span className="counter">最近 60 s</span>
      </header>
      <div className="wave-controls">
        <label className="driver-a">
          A{' '}
          <select
            aria-label="遥测车手 A"
            value={focus ?? ''}
            onChange={(e) => select(e.target.value)}
          >
            {!focus && <option value="">选择车手</option>}
            {drivers?.map((d) => (
              <option key={d.number} value={d.number}>
                {d.abbreviation ?? d.number}
              </option>
            ))}
          </select>
        </label>
        <label className="driver-b">
          B{' '}
          <select
            aria-label="遥测车手 B"
            value={other ?? ''}
            onChange={(e) => compare(e.target.value || null)}
          >
            <option value="">选择对比车手</option>
            {drivers
              ?.filter((d) => d.number !== focus)
              .map((d) => (
                <option key={d.number} value={d.number}>
                  {d.abbreviation ?? d.number}
                </option>
              ))}
          </select>
        </label>
        <span>油门 ━　刹车 ┄</span>
      </div>
      <Charts />
    </section>
  )
})
