import { useRaceStore } from '../../store/useRaceStore'
import { clock, formatGap, formatLap, missing } from '../../format'
import type { DriverState } from '../../types/generated/DriverState'

const tyres: Record<string, string> = {
  SOFT: 'S',
  MEDIUM: 'M',
  HARD: 'H',
  INTERMEDIATE: 'I',
  WET: 'W',
}
function Segments({ driver }: { driver: DriverState }) {
  return (
    <div className="segments" aria-label="微型计时段">
      {[0, 1, 2].map((index) => {
        const sector = driver.sectors.find((s) => s.index === index)
        const blocks = new Map(sector?.segments.map((s) => [s.index, s.color]))
        const count =
          sector?.segments.reduce(
            (n, s) => Math.max(n, Math.min(48, s.index + 1)),
            8,
          ) ?? 8
        return (
          <span key={index} className="sector">
            {Array.from({ length: count }, (_, i) => (
              <i
                key={i}
                className={'seg ' + (blocks.get(i) ?? 'unset')}
                title={`S${index + 1} · ${i + 1} · ${blocks.get(i) ?? '无数据'}`}
              />
            ))}
          </span>
        )
      })}
    </div>
  )
}

export function TimingTower() {
  const frame = useRaceStore((s) => s.frame)
  const focus = useRaceStore((s) => s.focus)
  const select = useRaceStore((s) => s.selectFocus)
  const drivers = frame?.state.drivers ?? []
  return (
    <section className="panel tower">
      <header className="panel-head">
        <div>
          <small>LIVE CLASSIFICATION</small>
          <h2>计分塔</h2>
        </div>
        <span className="counter">{drivers.length} 台赛车</span>
      </header>
      <div className="table-scroll">
        <table>
          <thead>
            <tr>
              {[
                '排名',
                '车手',
                'GAP',
                'INT',
                '上一圈',
                '最快圈',
                '微型计时段',
                '轮胎 / 胎龄',
                '进站',
              ].map((h) => (
                <th key={h}>{h}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {drivers.map((d) => {
              const tyre = tyres[d.tyre?.compound?.toUpperCase() ?? ''] ?? '?'
              return (
                <tr
                  key={d.number}
                  className={d.number === focus ? 'selected' : ''}
                  onClick={() => select(d.number)}
                >
                  <td>{d.position ?? missing}</td>
                  <td>
                    <button
                      className="driver"
                      aria-pressed={d.number === focus}
                      style={{ borderColor: d.team_color ?? '#777' }}
                      onClick={() => select(d.number)}
                    >
                      {d.abbreviation ?? '#' + d.number}
                    </button>
                    {(d.status === 'retired' ||
                      d.status === 'in_pit' ||
                      d.status === 'pit_lane_start') && (
                      <b className="tag">
                        {d.status === 'retired' ? 'DNF' : 'PIT'}
                      </b>
                    )}
                  </td>
                  <td>
                    {d.position === 1 ? 'LEAD' : formatGap(d.gap_to_leader)}
                  </td>
                  <td>{formatGap(d.interval)}</td>
                  <td>{formatLap(d.last_lap_time)}</td>
                  <td>{formatLap(d.best_lap_time)}</td>
                  <td>
                    <Segments driver={d} />
                  </td>
                  <td>
                    <b className={'tyre tyre-' + tyre}>{tyre}</b>{' '}
                    {d.tyre?.age_laps ?? missing}
                  </td>
                  <td>{d.pit_stops ?? missing}</td>
                </tr>
              )
            })}
          </tbody>
        </table>
      </div>
      {!drivers.length && (
        <div className="empty-grid">
          <strong>等待车手计时数据</strong>
          <p>载入录制或连接数据源后，排名将在这里更新。</p>
        </div>
      )}
      <footer className="tower-key">
        <span>
          <i className="seg purple" />
          全场最快
        </span>
        <span>
          <i className="seg green" />
          个人最快
        </span>
        <span>
          <i className="seg yellow" />
          慢于个人最快
        </span>
        <span>
          <i className="seg unset" />
          无数据
        </span>
        <time>{frame ? clock(frame.timestamp_ms) : '--:--:--'}</time>
      </footer>
    </section>
  )
}

export function Strategy() {
  const { frame, focus, comparison, compare } = useRaceStore()
  const driver = frame?.state.drivers.find((d) => d.number === focus)
  const predicted = focus ? frame?.pit_predictions?.[focus] : null
  const other = frame?.state.drivers.find((d) => d.number === comparison)
  return (
    <section className="panel strategy">
      <header className="panel-head">
        <div>
          <small>PIT STRATEGY</small>
          <h2>出站预测</h2>
        </div>
        <strong className="driver-code">
          {driver?.abbreviation ?? driver?.number ?? missing}
        </strong>
      </header>
      <div className="prediction">
        <div>
          <label>预计出站位置</label>
          <strong>
            {predicted ? 'P' + predicted.projected_position : missing}
          </strong>
        </div>
        <div>
          <label>进站损失</label>
          <b>
            21.0 <em>s</em>
          </b>
        </div>
      </div>
      <div className="neighbors">
        {(['ahead', 'behind'] as const).map((side, i) => {
          const n = predicted?.[side]
          const abbrev = frame?.state.drivers.find(
            (d) => d.number === n?.driver_number,
          )?.abbreviation
          return (
            <div key={side}>
              <label>{i ? '后车' : '前车'}</label>
              <b>{abbrev ?? n?.driver_number ?? missing}</b>
              <span>
                {n
                  ? n.gap_seconds === null
                    ? n.lap_difference + 'L'
                    : n.gap_seconds.toFixed(3) + 's'
                  : missing}
              </span>
            </div>
          )
        })}
      </div>
      <div className="comparison">
        <label htmlFor="compare">遥测对比</label>
        <select
          id="compare"
          value={comparison ?? ''}
          onChange={(e) => compare(e.target.value || null)}
        >
          <option value="">选择对比车手</option>
          {frame?.state.drivers
            .filter((d) => d.number !== focus)
            .map((d) => (
              <option key={d.number} value={d.number}>
                {d.abbreviation ?? d.number}
              </option>
            ))}
        </select>
      </div>
      {other && (
        <div className="telemetry">
          {[driver, other].map((d) => (
            <span key={d?.number}>
              {d?.abbreviation ?? d?.number}{' '}
              <b>{d?.telemetry?.speed_kph ?? missing}</b> km/h
            </span>
          ))}
        </div>
      )}
    </section>
  )
}
