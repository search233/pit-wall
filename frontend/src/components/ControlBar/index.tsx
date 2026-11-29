import { useState } from 'react'
import { useRaceStore } from '../../store/useRaceStore'
import { clock } from '../../format'

export function ControlBar() {
  const { delayMs, setDelayMs, status, command, busy, error } = useRaceStore()
  const [target, draft] = useState<number | null>(null)
  const replay = status?.mode === 'replay' && !!status.file
  const duration = status?.duration_ms ?? 0
  const message = error ?? status?.last_error
  const commit = () => {
    if (target !== null) {
      void command('seek', { target_timestamp_ms: target })
      draft(null)
    }
  }
  return (
    <footer className="controls">
      <div className="controls-inner">
        {message && (
          <p className="error" role="alert">
            {message}
          </p>
        )}
        <fieldset disabled={!replay || busy}>
          <legend>回放控制</legend>
          <div className="control-row">
            <button
              className="play"
              aria-label={status?.phase === 'playing' ? '暂停' : '播放'}
              onClick={() =>
                void command(status?.phase === 'playing' ? 'pause' : 'play')
              }
            >
              <span aria-hidden="true">{status?.phase === 'playing' ? 'Ⅱ' : '▶'}</span>
              {status?.phase === 'playing' ? '暂停' : '播放'}
            </button>
            <select
              aria-label="回放倍速"
              value={status?.speed ?? 1}
              onChange={(e) =>
                void command('speed', { speed: Number(e.target.value) })
              }
            >
              {[1, 5, ...(status?.speed === 10 ? [10] : []), 20].map((n) => (
                <option key={n} value={n}>
                  {n}x
                </option>
              ))}
            </select>
            <input
              aria-label="回放时间轴"
              type="range"
              min="0"
              max={duration || 1}
              step="1"
              disabled={!duration}
              value={Math.min(duration, target ?? status?.position_ms ?? 0)}
              onChange={(e) => draft(e.target.valueAsNumber)}
              onPointerUp={commit}
              onKeyUp={commit}
              onBlur={commit}
            />
            <time>
              {clock(target ?? status?.position_ms ?? 0)} / {clock(duration)}
            </time>
          </div>
        </fieldset>
        <div className="delay">
          <div className="control-heading">
            <label htmlFor="delay">防剧透延迟</label>
            <output>{(delayMs / 1000).toFixed(1)} s</output>
          </div>
          <div className="control-row">
            <input
              id="delay"
              type="range"
              min="0"
              max="180000"
              step="500"
              value={delayMs}
              onChange={(e) => setDelayMs(e.target.valueAsNumber)}
            />
            <button onClick={() => setDelayMs(delayMs - 1000)}>−1s</button>
            <button onClick={() => setDelayMs(delayMs + 1000)}>+1s</button>
            <button onClick={() => setDelayMs(0)}>归零</button>
          </div>
        </div>
      </div>
    </footer>
  )
}
