import type { CSSProperties } from 'react'
import { useRaceStore } from '../../store/useRaceStore'
import { liveSourceRunning } from '../../store/sourceStatus'
import { formatGap, formatLap, missing } from '../../format'
import type { DriverState } from '../../types/generated/DriverState'
import type { TimingColor } from '../../types/generated/TimingColor'
import type { SegmentColor } from '../../types/generated/SegmentColor'
import './timing.css'

const tyres: Record<string, string> = {
  SOFT: 'S',
  MEDIUM: 'M',
  HARD: 'H',
  INTERMEDIATE: 'I',
  WET: 'W',
}

const segmentLabels: Record<SegmentColor, string> = {
  purple: '全场最快',
  green: '个人最快',
  yellow: '慢于个人最快',
  pit_lane: '维修区',
  unset: '无数据',
  unknown: '未知状态',
}

function TimeValue({ label, value, color, className = '' }: {
  label: string
  value: string
  color?: TimingColor | null
  className?: string
}) {
  const grade = value !== missing ? color : null
  const description = grade ? segmentLabels[grade] : null
  return (
    <span className={`timing-value ${className}`} data-time-color={grade ?? undefined}
      title={[label, value, description].filter(Boolean).join(' · ')}>
      <span className="sr-only">{label} </span>{value}
      {description && <span className="sr-only">，{description}</span>}
    </span>
  )
}

function Segments({ driver }: { driver: DriverState }) {
  return (
    <span className="timing-sectors">
      {[0, 1, 2].map((index) => {
        const sector = driver.sectors.find((s) => s.index === index)
        const blocks = new Map(sector?.segments.map((s) => [s.index, s.color]))
        const count = sector?.segments.reduce(
          (n, s) => Math.max(n, Math.min(48, s.index + 1)), 8,
        ) ?? 8
        return (
          <span key={index} className="timing-sector">
            <span className="timing-strip">
              {Array.from({ length: count }, (_, i) => {
                const color = blocks.get(i) ?? 'unset'
                return <i key={i} className={'timing-block ' + color}
                  title={`S${index + 1} · ${i + 1} · ${segmentLabels[color]}`} />
              })}
            </span>
            <TimeValue className="timing-sector-time" label={`S${index + 1}`}
              value={sector?.time ?? missing} color={sector?.time_color} />
          </span>
        )
      })}
    </span>
  )
}

type TimingColumns = { telemetry: boolean; gap: boolean; interval: boolean }

function TimingHeading({ columns }: { columns: TimingColumns }) {
  const gapTitle = [columns.gap && '距领跑者', columns.interval && '距前车'].filter(Boolean).join(' / ')
  const gapLabel = [columns.gap && 'GAP', columns.interval && 'INT'].filter(Boolean).join(' / ')
  return (
    <div className="timing-column">
      <div className="timing-line timing-heading">
        <span className="timing-driver"><span className="timing-pos">排名</span><span>车手</span></span>
        {columns.telemetry && <span className="timing-speed">速度 / 挡位</span>}
        {gapLabel && <span className="timing-gaps" title={gapTitle}>{gapLabel}</span>}
        <span className="timing-laps">上圈 / 最快</span>
        <span className="timing-sectors"><span>S1</span><span>S2</span><span>S3</span></span>
        <span className="timing-tyre">轮胎 / 进站</span>
      </div>
    </div>
  )
}

function TimingRow({ driver, columns, selected, select }: {
  driver: DriverState
  columns: TimingColumns
  selected: boolean
  select: (number: string) => void
}) {
  const telemetry = driver.telemetry
  const gear = telemetry?.gear
  const compound = driver.tyre?.compound?.toUpperCase()
  const tyre = (compound && tyres[compound]) || '?'
  const status = driver.status === 'retired' ? 'DNF'
    : driver.status === 'in_pit' || driver.status === 'pit_lane_start' ? 'PIT'
    : driver.status === 'stopped' ? 'STOP' : null
  return (
    <li className="timing-column">
      <button type="button" className="timing-line timing-row" aria-pressed={selected}
        style={{ '--team-color': driver.team_color ?? '#8b99a6' } as CSSProperties}
        onClick={() => select(driver.number)}>
        <span className="timing-driver">
          <span className="timing-pos" data-position={driver.position}>
            <span className="sr-only">排名 </span>{driver.position ?? missing}
          </span>
          <span className="timing-identity" title={[driver.full_name, driver.team_name].filter(Boolean).join(' · ')}>
            <strong className="timing-code">{driver.abbreviation ?? '#' + driver.number}</strong>
            <span className="timing-secondary">
              {status ? <span className="timing-status">{status}</span>
                : driver.team_name ?? (driver.abbreviation ? '#' + driver.number : missing)}
            </span>
          </span>
        </span>
        {columns.telemetry && (
          <span className="timing-speed">
            <span><span className="sr-only">速度 </span>{telemetry?.speed_kph ?? missing}<small> km/h</small></span>
            <small className="timing-gear">挡位 <b>{gear === 0 ? 'N' : gear === -1 ? 'R' : gear ?? missing}</b></small>
          </span>
        )}
        {(columns.gap || columns.interval) && (
          <span className="timing-gaps">
            {columns.gap && <span><span className="sr-only">距领跑者 </span>
              {driver.position === 1 ? 'LEAD' : formatGap(driver.gap_to_leader)}</span>}
            {columns.interval && <span className={columns.gap ? 'timing-secondary' : undefined}>
              <span className="sr-only">距前车 </span>{formatGap(driver.interval)}</span>}
          </span>
        )}
        <span className="timing-laps">
          <TimeValue label="上一圈" value={formatLap(driver.last_lap_time)} color={driver.last_lap_color} />
          <TimeValue className="timing-secondary" label="最快圈" value={formatLap(driver.best_lap_time)}
            color={driver.best_lap_color} />
        </span>
        <Segments driver={driver} />
        <span className="timing-tyre">
          <span className="timing-tyre-line" title={compound}>
            <b className={'timing-compound tyre-' + tyre}><span className="sr-only">轮胎 </span>{tyre}</b>
            <span><span className="sr-only">胎龄 </span>{driver.tyre?.age_laps ?? missing}<small> 圈</small></span>
          </span>
          <span className="timing-secondary"><span className="sr-only">进站 </span>{driver.pit_stops ?? missing} 停</span>
        </span>
      </button>
    </li>
  )
}

export function TimingTower() {
  const frame = useRaceStore((s) => s.frame)
  const focus = useRaceStore((s) => s.focus)
  const select = useRaceStore((s) => s.selectFocus)
  const drivers = frame?.state.drivers ?? []
  const status = useRaceStore((s) => s.status)
  const canShowTelemetry = status?.mode === 'replay' || (
    liveSourceRunning(status) && status?.connection_status === 'connected' &&
    status.subscribed_channels.includes('CarData.z')
  )
  const replay = status?.mode === 'replay'
  const columns: TimingColumns = {
    telemetry: canShowTelemetry && drivers.some((d) => d.telemetry?.speed_kph != null || d.telemetry?.gear != null),
    // P1's zero is implied by its rank and does not establish gap coverage.
    gap: replay || drivers.some((d) => d.position !== 1 && Number.isFinite(d.gap_to_leader?.value)),
    interval: replay || drivers.some((d) => Number.isFinite(d.interval?.value)),
  }
  const split = drivers.length >= 10
  return (
    <section id="timing" className={'panel tower timing-tower' + (split ? ' timing-full-grid' : '')}
      aria-labelledby="timing-title" data-telemetry={columns.telemetry} data-gaps={columns.gap || columns.interval}>
      <header className="panel-head">
        <h2 id="timing-title">车手计时榜</h2>
        <span className="timing-count">{drivers.length} 台赛车</span>
      </header>
      {drivers.length > 0 ? (
        <>
          <div className="timing-headings" aria-hidden="true">
            <TimingHeading columns={columns} />
            {split && <TimingHeading columns={columns} />}
          </div>
          <ol className="timing-entries" aria-label="车手排名"
            style={{ '--timing-rows': Math.ceil(drivers.length / 2) } as CSSProperties}>
            {drivers.map((driver) => <TimingRow key={driver.number} driver={driver} columns={columns}
              selected={driver.number === focus} select={select} />)}
          </ol>
        </>
      ) : (
        <div className="empty-grid">
          <strong>等待车手计时数据</strong>
          <p>载入回放或连接实时数据源后显示排名。</p>
        </div>
      )}
      {drivers.length > 0 && (
        <footer className="timing-legend" aria-label="计时成绩与微型计时段颜色">
          {(['purple', 'green', 'yellow', 'pit_lane', 'unset'] as const).map((color) => (
            <span key={color}><i className={'timing-block ' + color} />{segmentLabels[color]}</span>
          ))}
        </footer>
      )}
    </section>
  )
}
