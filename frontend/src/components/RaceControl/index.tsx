import { useRaceStore } from '../../store/useRaceStore'
import { missing } from '../../format'
import type { TrackFlag } from '../../types/generated/TrackFlag'

const flags: Record<TrackFlag, string> = {
  unknown: '等待赛道信号',
  green: '绿旗 · 赛道畅通',
  yellow: '黄旗 · 减速',
  red: '红旗 · 比赛暂停',
  safety_car: 'SC · 安全车',
  virtual_safety_car: 'VSC · 虚拟安全车',
  virtual_safety_car_ending: 'VSC · 即将结束',
}

export function FlagBanner() {
  const flag = useRaceStore((s) => s.frame?.state.flag ?? 'unknown')
  return (
    <div className={'flag flag-' + flag} role="status">
      <span className="flag-icon" aria-hidden="true">⚑</span>
      {flags[flag]}
    </div>
  )
}

export function RaceControl() {
  const messages = useRaceStore((s) => s.frame?.state.messages)
  return (
    <section className="panel notices" id="race-control" aria-labelledby="notice-title">
      <header className="panel-head">
        <h2 id="notice-title">赛会通告</h2>
        <span className="counter">{messages?.length ?? 0} 条</span>
      </header>
      <ol>
        {messages?.length ? [...messages].reverse().map((m) => (
          <li className="notice" key={m.index}>
            <time dateTime={m.utc ?? undefined}>{m.utc ? m.utc.slice(11, 19) + ' UTC' : missing}</time>
            <span className="notice-flag" data-flag={m.flag?.toLowerCase()} aria-hidden="true">⚑</span>
            <p>{m.message}</p>
            <span className="notice-meta">
              {m.category && <span>{m.category}</span>}
              {m.lap != null && <span>第 {m.lap} 圈</span>}
            </span>
          </li>
        )) : <li className="notice-empty">暂无赛会消息</li>}
      </ol>
    </section>
  )
}

export function Weather() {
  const w = useRaceStore((s) => s.frame?.state.weather)
  const conditions = [
    ['赛道温度', w?.track_temp_c, '°C'],
    ['气温', w?.air_temp_c, '°C'],
    ['湿度', w?.humidity_pct, '%'],
    ['风速', w?.wind_speed_mps, 'm/s'],
    ['风向', w?.wind_direction_deg, '°'],
    ['气压', w?.pressure_mbar, 'hPa'],
    ['降雨', w?.rainfall == null ? null : w.rainfall ? '有雨' : '无雨', ''],
  ] as const
  return (
    <dl className="weather" aria-label="赛道气象">
      {conditions.map(([name, value, unit]) => (
        <div key={name}>
          <dt>{name}</dt>
          <dd>{value ?? missing}{value != null && unit && <em>{unit}</em>}</dd>
        </div>
      ))}
    </dl>
  )
}
