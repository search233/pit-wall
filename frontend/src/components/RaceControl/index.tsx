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
      <span className="flag-icon" aria-hidden="true">
        ⚑
      </span>
      <b>{flags[flag]}</b>
      <small>TRACK STATUS</small>
    </div>
  )
}
export function RaceControl() {
  const messages = useRaceStore((s) => s.frame?.state.messages)
  return (
    <section className="panel notices">
      <header className="panel-head">
        <div>
          <small>RACE CONTROL</small>
          <h2>赛会通告</h2>
        </div>
        <span className="counter">FIA</span>
      </header>
      <ol>
        {messages?.length ? (
          [...messages].reverse().map((m) => (
            <li key={m.index}>
              <div>
                <time>{m.utc ? m.utc.slice(11, 19) + ' UTC' : missing}</time>
                <b className="tag">{m.category ?? '通告'}</b>
              </div>
              <p>{m.message}</p>
            </li>
          ))
        ) : (
          <li className="muted">暂无赛会消息</li>
        )}
      </ol>
    </section>
  )
}
export function Weather() {
  const w = useRaceStore((s) => s.frame?.state.weather)
  return (
    <section className="panel weather">
      <header className="panel-head">
        <div>
          <small>TRACK CONDITIONS</small>
          <h2>赛道气象</h2>
        </div>
      </header>
      <dl>
        {[
          ['气温', w?.air_temp_c, '°C'],
          ['赛道温度', w?.track_temp_c, '°C'],
          ['湿度', w?.humidity_pct, '%'],
          ['风速', w?.wind_speed_mps, 'm/s'],
          ['风向', w?.wind_direction_deg, '°'],
          [
            '降雨',
            w?.rainfall == null ? null : w.rainfall ? '有雨' : '无雨',
            '',
          ],
        ].map(([name, value, unit]) => (
          <div key={name}>
            <dt>{name}</dt>
            <dd>
              {value ?? missing} <em>{unit}</em>
            </dd>
          </div>
        ))}
      </dl>
    </section>
  )
}
