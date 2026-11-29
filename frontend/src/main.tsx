import { StrictMode, useEffect, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { useRaceStore } from './store/useRaceStore'
import { liveSourceRunning, sourceIndicator } from './store/sourceStatus'
import { FlagBanner, RaceControl, Weather } from './components/RaceControl'
import { TimingTower } from './components/TimingTower'
import { TrackMap } from './components/TrackMap'
import { ControlBar } from './components/ControlBar'
import { clock } from './format'
import './index.css'
import './components/monitor.css'

function DataSource() {
  const status = useRaceStore((s) => s.status)
  const connection = useRaceStore((s) => s.connection)
  const hasFrame = useRaceStore((s) => s.frame !== null)
  const command = useRaceStore((s) => s.command)
  const busy = useRaceStore((s) => s.busy)
  const [path, setPath] = useState('fixtures/session.jsonl.zst')
  const indicator = sourceIndicator(connection, status)
  const liveRunning = liveSourceRunning(status)
  return (
    <div className="source">
      <span className={'link ' + indicator.state} role="status">
        <i aria-hidden="true" />
        {indicator.label}
        {hasFrame && status?.mode === 'live' && indicator.state !== 'connected' && ' · 缓存画面'}
      </span>
      <details>
        <summary>数据源</summary>
        <div className="source-menu">
          <form onSubmit={(event) => {
            event.preventDefault()
            if (path.trim()) void command('load', { path: path.trim() })
          }}>
            <label htmlFor="file">服务器上的回放文件</label>
            <input id="file" value={path} onChange={(e) => setPath(e.target.value)} />
            <button disabled={busy || !path.trim()}>加载回放</button>
          </form>
          <button disabled={busy || !status} onClick={() => void command(liveRunning ? 'stopLive' : 'startLive')}>
            {liveRunning ? '断开实时源' : '切换至实时源'}
          </button>
        </div>
      </details>
    </div>
  )
}

function SessionCountdown() {
  const frame = useRaceStore((s) => s.frame)
  const status = useRaceStore((s) => s.status)
  const delayMs = useRaceStore((s) => s.delayMs)
  const receivedAt = useRaceStore((s) => s.receivedAt)
  const connection = useRaceStore((s) => s.connection)
  const reading = frame?.state.session_clock
  const live = reading?.running && status?.mode === 'live' && status.phase === 'playing'
    && status.connection_status === 'connected' && connection === 'connected'
  const [, tick] = useState(0)
  useEffect(() => {
    if (!live) return
    const timer = window.setInterval(() => tick((n) => n + 1), 250)
    return () => window.clearInterval(timer)
  }, [live])

  if (!reading || !frame) return null
  let elapsed = 0
  if (reading.running) {
    if (live) elapsed = performance.now() - receivedAt
    // During delayed replay the undelayed playback head belongs to another frame.
    else if (status?.mode === 'replay' && delayMs === 0) elapsed = status.position_ms - frame.timestamp_ms
  }
  const remaining = Math.max(0, reading.remaining_ms - Math.max(0, elapsed))
  return <dd>{clock(Math.ceil(remaining / 1000) * 1000)}</dd>
}

function Session() {
  const frame = useRaceStore((s) => s.frame)
  const mode = useRaceStore((s) => s.status?.mode)
  const hasReplay = useRaceStore((s) => !!s.status?.file)
  const state = frame?.state
  const circuit = state?.circuit_short_name
  const session = state?.session_name
  const showCircuit = circuit && !session?.toLowerCase().includes(circuit.toLowerCase())
  return (
    <header className="session" aria-label="场次概况">
      <div className="session-summary">
        <div className="session-identity">
          <div className="session-kicker">
            <span className="session-brand">PIT WALL</span>
            {mode === 'live' ? '实时场次' : hasReplay ? '场次回放' : '场次监控'}
          </div>
          <h1>
            {showCircuit && <span>{circuit}</span>}
            {showCircuit && session && <span className="session-separator" aria-hidden="true"> / </span>}
            {session ?? (showCircuit ? '' : '策略维修墙')}
          </h1>
        </div>
        <div className="session-facts">
          <FlagBanner />
          <dl className="session-stats">
            {(state?.current_lap != null || state?.total_laps != null) && (
              <div>
                <dt>{state.current_lap != null ? '比赛圈数' : '计划圈数'}</dt>
                <dd>
                  {state.current_lap ?? state.total_laps}
                  {state.current_lap != null && state.total_laps != null && <em> / {state.total_laps}</em>}
                </dd>
              </div>
            )}
            {state?.session_clock && (
              <div>
                <dt>场次剩余</dt>
                <SessionCountdown />
              </div>
            )}
          </dl>
        </div>
      </div>
      <Weather />
      <DataSource />
    </header>
  )
}

function App() {
  const start = useRaceStore((s) => s.start)
  useEffect(start, [start])
  return (
    <div className="console">
      <main>
        <Session />
        <div className="board">
          <TimingTower />
          <TrackMap />
          <RaceControl />
        </div>
      </main>
      <ControlBar />
    </div>
  )
}

createRoot(document.getElementById('root')!).render(
  <StrictMode><App /></StrictMode>,
)
