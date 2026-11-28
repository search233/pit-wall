import { StrictMode, useEffect, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { useRaceStore } from './store/useRaceStore'
import { liveSourceRunning, sourceIndicator } from './store/sourceStatus'
import { FlagBanner, RaceControl, Weather } from './components/RaceControl'
import { Strategy, TimingTower } from './components/TimingTower'
import { TrackMap } from './components/TrackMap'
import { TelemetryPanel } from './components/Telemetry'
import { ControlBar } from './components/ControlBar'
import { clock, missing } from './format'
import './index.css'
import './components/monitor.css'

function App() {
  const { start, status, connection, frame, command, busy } = useRaceStore()
  const [path, setPath] = useState('fixtures/session.jsonl.zst')
  useEffect(start, [start])
  const state = frame?.state
  const indicator = sourceIndicator(connection, status)
  const liveRunning = liveSourceRunning(status)
  return (
    <div className="console font-mono tabular-nums">
      <nav className="topbar">
        <div className="brand">
          <span className="mark" aria-hidden="true">
            <i />
            <i />
            <i />
          </span>
          PIT WALL
        </div>
        <div className="source">
          <span className={'link ' + indicator.state} role="status">
            <i />
            {indicator.label}
            {frame && status?.mode === 'live' && indicator.state !== 'connected' && ' · 缓存画面'}
          </span>
          <details>
            <summary>数据源 ▾</summary>
            <div className="source-menu">
              <h3>数据源</h3>
              <form
                onSubmit={(e) => {
                  e.preventDefault()
                  if (path.trim()) void command('load', { path: path.trim() })
                }}
              >
                <label htmlFor="file">服务器上的回放文件</label>
                <input
                  id="file"
                  value={path}
                  onChange={(e) => setPath(e.target.value)}
                />
                <button disabled={busy || !path.trim()}>加载回放</button>
              </form>
              <button
                disabled={busy || !status}
                onClick={() => void command(liveRunning ? 'stopLive' : 'startLive')}
              >
                {liveRunning ? '断开实时源' : '切换至实时源'}
              </button>
            </div>
          </details>
        </div>
      </nav>
      <main>
        <header className="session">
          <div>
            <small>
              {status?.mode === 'live'
                ? 'LIVE SESSION'
                : status?.file
                  ? 'SESSION REPLAY'
                  : 'SESSION MONITOR'}
            </small>
            <h1>{state?.session_name ?? '策略维修墙'}</h1>
          </div>
          <div className="session-stats">
            <div>
              <label>比赛圈数</label>
              <b>
                {state?.current_lap ?? missing}
                <em> / {state?.total_laps ?? missing}</em>
              </b>
            </div>
            <div>
              <label>比赛时间</label>
              <b>{frame ? clock(frame.timestamp_ms) : '--:--:--'}</b>
            </div>
          </div>
        </header>
        <FlagBanner />
        <div className="layout">
          <div className="stack">
            <TimingTower />
            <RaceControl />
          </div>
          <aside className="stack">
            <Strategy />
            <Weather />
          </aside>
        </div>
        <div className="analysis-layout">
          <TrackMap />
          <TelemetryPanel />
        </div>
      </main>
      <ControlBar />
    </div>
  )
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
)
